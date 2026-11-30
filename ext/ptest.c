/*
 * The ptest extension (docs/spec/extension.md).
 *
 * Without ptest.map it does nothing at all: ptest passes the settings only to the php workers of a run that
 * executes instrumented code, and a php that loads the extension through its own configuration must behave as
 * if it were not there.
 *
 * With ptest.map, when php compiles a file and opens it with its own plain file wrapper at a real path that is in
 * the map, php opens, names and closes the original as it always does, and only the bytes it reads are replaced by
 * the instrumented code. So __FILE__, errors, get_included_files() and the resources stay those of the original.
 * The extension never predicts which file php will open: it looks at the handle after php has opened it.
 *
 * The map is a sequence of entries of 6 fields, each field ended by a NUL byte (which no path contains):
 *   real path of the original, path of the instrumented code,
 *   length of the original, XXH64 of the original, length of the instrumented code, XXH64 of the instrumented code
 * Lengths are decimal; hashes are 16 lowercase hexadecimal digits, as php's hash('xxh64', ...) prints them.
 */
#ifdef HAVE_CONFIG_H
#include "config.h"
#endif

#include "php.h"
#include "php_ini.h"
#include "SAPI.h"
#include "main/php_streams.h"
#include "php_ptest.h"

/* php installs xxhash.h with its headers; inlined, so the extension does not depend on ext/hash's symbols. */
#define XXH_INLINE_ALL
#include "ext/hash/xxhash/xxhash.h"

#include <errno.h>
#include <fcntl.h>
#include <stdio.h>
#include <string.h>
#include <sys/stat.h>
#include <unistd.h>

#define PTEST_FIELDS 6

typedef struct {
	/* The map key, kept here to report the first file skipped for a reason. */
	const char *original;
	const char *instrumented;
	size_t original_length;
	XXH64_hash_t original_hash;
	size_t instrumented_length;
	XXH64_hash_t instrumented_hash;
} ptest_entry;

/* Why a file of the map was compiled without its instrumented code (docs/spec/extension.md, 差し替え). */
typedef enum {
	PTEST_WRAPPER,    /* read through a stream wrapper or filter of the user */
	PTEST_CHANGED,    /* the original is not what ptest instrumented */
	PTEST_UNREADABLE, /* the instrumented code cannot be read */
	PTEST_MISMATCH,   /* the instrumented code is not what ptest wrote */
	PTEST_REASONS
} ptest_reason;

static const char *const ptest_reason_names[PTEST_REASONS] = {"wrapper", "changed", "unreadable", "mismatch"};

static zend_long ptest_substituted;
static zend_long ptest_skipped[PTEST_REASONS];
/*
 * ptest.report made absolute at startup (NULL without it), and for each report the process that last wrote it.
 * A process writes each report once, so that ptest learns of the skip even if the process then ends in any way.
 */
static char *ptest_report;

/*
 * What ptest is told, one file per process each: a file read through a wrapper or filter of the user (the run goes
 * on), and instrumented code that cannot be used (the run stops). Both reasons of the latter share one file, so
 * that ptest looks for one name before it accepts a reply.
 */
typedef enum {
	PTEST_REPORT_WRAPPER,
	PTEST_REPORT_UNAVAILABLE,
	PTEST_REPORTS
} ptest_report_kind;

static const char *const ptest_report_names[PTEST_REPORTS] = {"wrapper", "unavailable"};
static pid_t ptest_reported[PTEST_REPORTS];
/* Points into the map, which lives until the module shuts down. */
static const char *ptest_first_skipped[PTEST_REASONS];
/* The first file whose instrumented code could not be used (unreadable or mismatch), and why. */
static const char *ptest_first_unavailable;
static ptest_reason ptest_first_unavailable_reason;

static HashTable ptest_map;
static bool ptest_map_ready;
static zend_long ptest_records;
static zend_class_entry *ptest_coverage_ce;
static zend_op_array *(*ptest_next_compile_file)(zend_file_handle *file_handle, int type);
static zend_result (*ptest_next_stream_open)(zend_file_handle *handle);

PHP_INI_BEGIN()
	PHP_INI_ENTRY("ptest.map", "", PHP_INI_SYSTEM, NULL)
	PHP_INI_ENTRY("ptest.records", "0", PHP_INI_SYSTEM, NULL)
	PHP_INI_ENTRY("ptest.report", "", PHP_INI_SYSTEM, NULL)
PHP_INI_END()

static void ptest_entry_free(zval *zv)
{
	/* The entry and its strings are one allocation. */
	free(Z_PTR_P(zv));
}

static bool ptest_parse_length(const char *text, size_t *length)
{
	unsigned long long value = 0;

	if (!*text) {
		return false;
	}
	for (; *text; text++) {
		if (*text < '0' || *text > '9' || value > (ULLONG_MAX - 9) / 10) {
			return false;
		}
		value = value * 10 + (unsigned long long) (*text - '0');
	}
	if (value > SIZE_MAX - ZEND_MMAP_AHEAD - 1) {
		return false;
	}
	*length = (size_t) value;
	return true;
}

static bool ptest_parse_hash(const char *text, XXH64_hash_t *hash)
{
	XXH64_hash_t value = 0;
	int digits = 0;

	for (; *text; text++, digits++) {
		char c = *text;
		unsigned digit;

		if (c >= '0' && c <= '9') {
			digit = (unsigned) (c - '0');
		} else if (c >= 'a' && c <= 'f') {
			digit = (unsigned) (c - 'a' + 10);
		} else {
			return false;
		}
		value = (value << 4) | digit;
	}
	if (digits != 16) {
		return false;
	}
	*hash = value;
	return true;
}

static bool ptest_add_entry(char **fields)
{
	size_t original_size = strlen(fields[0]) + 1;
	size_t instrumented_size = strlen(fields[1]) + 1;
	ptest_entry parsed;
	ptest_entry *entry;
	char *strings;

	if (fields[0][0] != '/' || fields[1][0] != '/'
		|| !ptest_parse_length(fields[2], &parsed.original_length)
		|| !ptest_parse_hash(fields[3], &parsed.original_hash)
		|| !ptest_parse_length(fields[4], &parsed.instrumented_length)
		|| !ptest_parse_hash(fields[5], &parsed.instrumented_hash)) {
		return false;
	}
	entry = malloc(sizeof(*entry) + original_size + instrumented_size);
	if (!entry) {
		return false;
	}
	strings = (char *) (entry + 1);
	memcpy(strings, fields[0], original_size);
	memcpy(strings + original_size, fields[1], instrumented_size);
	*entry = parsed;
	entry->original = strings;
	entry->instrumented = strings + original_size;
	if (!zend_hash_str_add_ptr(&ptest_map, fields[0], original_size - 1, entry)) {
		/* The same original twice: the map is not one ptest wrote. */
		free(entry);
		return false;
	}
	return true;
}

/* Reads a whole file with malloc(), outside php's memory. NULL with errno set when it cannot. */
static char *ptest_read_file(const char *path, size_t *length)
{
	struct stat info;
	char *buffer = NULL;
	size_t capacity = 0;
	size_t done = 0;
	/* O_NONBLOCK: a FIFO in place of the file must not hang php; it is refused below as not a regular file. */
	int fd = open(path, O_RDONLY | O_CLOEXEC | O_NONBLOCK);

	if (fd < 0) {
		return NULL;
	}
	if (fstat(fd, &info) != 0) {
		int error = errno;

		close(fd);
		errno = error;
		return NULL;
	}
	if (!S_ISREG(info.st_mode)) {
		close(fd);
		errno = S_ISDIR(info.st_mode) ? EISDIR : EINVAL;
		return NULL;
	}
	for (;;) {
		ssize_t got;

		if (done == capacity) {
			char *larger;

			capacity = capacity ? capacity * 2 : (size_t) info.st_size + 1;
			larger = realloc(buffer, capacity);
			if (!larger) {
				free(buffer);
				close(fd);
				errno = ENOMEM;
				return NULL;
			}
			buffer = larger;
		}
		got = read(fd, buffer + done, capacity - done);
		if (got < 0 && errno == EINTR) {
			continue;
		}
		if (got < 0) {
			int error = errno;

			free(buffer);
			close(fd);
			errno = error;
			return NULL;
		}
		if (got == 0) {
			break;
		}
		done += (size_t) got;
	}
	close(fd);
	*length = done;
	return buffer;
}

/* Fails the startup on anything the map should not contain: running without the instrumented code must not go unnoticed. */
static bool ptest_load_map(const char *path)
{
	size_t length;
	char *text = ptest_read_file(path, &length);
	char *fields[PTEST_FIELDS];
	size_t start = 0;
	int count = 0;

	if (!text) {
		zend_error(E_CORE_WARNING, "ptest: cannot read the map %s: %s", path, strerror(errno));
		return false;
	}
	if (length > 0 && text[length - 1] != '\0') {
		zend_error(E_CORE_WARNING, "ptest: the map %s does not end with a NUL byte", path);
		free(text);
		return false;
	}
	for (size_t i = 0; i < length; i++) {
		if (text[i] != '\0') {
			continue;
		}
		fields[count++] = text + start;
		start = i + 1;
		if (count == PTEST_FIELDS) {
			if (!ptest_add_entry(fields)) {
				zend_error(E_CORE_WARNING, "ptest: the map %s has an invalid entry for %s", path, fields[0]);
				free(text);
				return false;
			}
			count = 0;
		}
	}
	free(text);
	if (count != 0) {
		zend_error(E_CORE_WARNING, "ptest: the map %s ends in the middle of an entry", path);
		return false;
	}
	return true;
}

/* ptest needs one byte per line of the instrumented files; anything near this is not a map ptest wrote. */
#define PTEST_MAX_RECORDS ((size_t) INT32_MAX)

static bool ptest_parse_records(const char *text)
{
	size_t value;

	if (!text || !ptest_parse_length(text, &value) || value > PTEST_MAX_RECORDS) {
		return false;
	}
	ptest_records = (zend_long) value;
	return true;
}

/*
 * The last resort when the report cannot be created (the directory was removed, no descriptor is left): one line on
 * the standard error of the process, which ptest reads when the process ends without replying. Written only when
 * that is still the pipe ptest started the worker with, so that a file a test opened in its place is not touched.
 * The path is preceded by its length, so that the line can be read whatever the path contains.
 */
static void ptest_tell_stderr(ptest_reason reason, const char *original)
{
	struct stat stderr_stat;
	char line[MAXPATHLEN + 128];
	int length;

	if (fstat(STDERR_FILENO, &stderr_stat) != 0 || !S_ISFIFO(stderr_stat.st_mode)) {
		return;
	}
	length = snprintf(line, sizeof(line), "\nptest-extension: unavailable %s %zu:%s\n", ptest_reason_names[reason],
		strlen(original), original);
	if (length < 0 || (size_t) length >= sizeof(line)) {
		return;
	}
	if (write(STDERR_FILENO, line, (size_t) length) < 0) {
		/* Nothing more can be done. */
	}
}

/*
 * Creates <ptest.report>.<pid>.<report> holding "<reason>\0<original path>", with C I/O only, so that nothing the
 * script can see changes. Errors are ignored: the report is ptest's business, and php must run as it would without.
 */
static void ptest_write_report(ptest_report_kind report, ptest_reason reason, const char *original)
{
	pid_t pid = getpid();
	/* Not php's memory: the script must not see memory_get_usage() or its peak change. */
	char path[MAXPATHLEN];
	int length;
	int fd;

	if (!ptest_report || ptest_reported[report] == pid) {
		return;
	}
	ptest_reported[report] = pid;
	length = snprintf(path, sizeof(path), "%s.%ld.%s", ptest_report, (long) pid, ptest_report_names[report]);
	if (length < 0 || (size_t) length >= sizeof(path)) {
		return;
	}
	fd = open(path, O_CREAT | O_EXCL | O_WRONLY | O_CLOEXEC, 0644);
	if (fd < 0) {
		if (report == PTEST_REPORT_UNAVAILABLE) {
			ptest_tell_stderr(reason, original);
		}
		return;
	}
	/* Both writes are ignored on failure: ptest reads what it finds. */
	if (write(fd, ptest_reason_names[reason], strlen(ptest_reason_names[reason]) + 1) >= 0
		&& write(fd, original, strlen(original)) < 0) {
		/* Nothing more to do. */
	}
	close(fd);
}

static void ptest_skip(ptest_reason reason, const ptest_entry *entry)
{
	if (ptest_skipped[reason]++ == 0) {
		ptest_first_skipped[reason] = entry->original;
	}
	if ((reason == PTEST_UNREADABLE || reason == PTEST_MISMATCH) && !ptest_first_unavailable) {
		ptest_first_unavailable = entry->original;
		ptest_first_unavailable_reason = reason;
	}
	/* A changed original is what the test asked for; ptest is not told. */
	if (reason == PTEST_WRAPPER) {
		ptest_write_report(PTEST_REPORT_WRAPPER, reason, entry->original);
	} else if (reason == PTEST_UNREADABLE || reason == PTEST_MISMATCH) {
		ptest_write_report(PTEST_REPORT_UNAVAILABLE, reason, entry->original);
	}
}

/* Makes ptest.report absolute against the working directory php started in, before any script can change it. */
static bool ptest_set_report(const char *report)
{
	char cwd[MAXPATHLEN];
	size_t length;

	if (!report || !*report) {
		return true;
	}
	if (report[0] == '/') {
		ptest_report = strdup(report);
		return ptest_report != NULL;
	}
	if (!getcwd(cwd, sizeof(cwd))) {
		return false;
	}
	length = strlen(cwd) + 1 + strlen(report) + 1;
	ptest_report = malloc(length);
	if (!ptest_report) {
		return false;
	}
	snprintf(ptest_report, length, "%s/%s", cwd, report);
	return true;
}

/* The length of the "scheme://" that text starts with, as php_resolve_path() (main/fopen_wrappers.c) sees one; 0 if none. */
static size_t ptest_scheme_length(const char *text)
{
	const char *p = text;

	while (isalnum((unsigned char) *p) || *p == '+' || *p == '-' || *p == '.') {
		p++;
	}
	if (*p != ':' || p - text <= 1 || p[1] != '/' || p[2] != '/' || (p - text == 2 && text[0] == '.' && text[1] == '.')) {
		return 0;
	}
	return (size_t) (p + 3 - text);
}

/*
 * The file of the map that an absolute name points to, by its text alone: normalised without resolving symbolic
 * links (CWD_EXPAND), so that neither the file system nor a stream wrapper of the user is asked. Used only to count
 * a read through a wrapper when php did not report the path it opened. A relative name is not looked up: php may
 * have found it in the include_path or the script's directory, not where the working directory points, and a
 * notice naming a file that was never read through a wrapper would be wrong. Such names, and names that match only
 * once symbolic links are resolved, go uncounted.
 */
static ptest_entry *ptest_find_by_name(const char *name)
{
	char path[MAXPATHLEN];
	size_t scheme;

	/* php://filter opens the path after "/resource=" (ext/standard/php_fopen_wrapper.c). */
	while (strncasecmp(name, "php://filter/", 13) == 0) {
		const char *resource = strstr(name + 6, "/resource=");

		if (!resource) {
			return NULL;
		}
		name = resource + 10;
	}
	scheme = ptest_scheme_length(name);
	if (scheme) {
		if (scheme != 7 || strncasecmp(name, "file://", 7) != 0) {
			return NULL;
		}
		name += 7;
		/* php's plain wrapper takes file://localhost/... as the local path (main/streams/streams.c). */
		if (strncasecmp(name, "localhost/", 10) == 0) {
			name += 9;
		}
	}
	if (!IS_ABSOLUTE_PATH(name, strlen(name)) || !expand_filepath_with_mode(name, path, NULL, 0, CWD_EXPAND)) {
		return NULL;
	}
	return zend_hash_str_find_ptr(&ptest_map, path, strlen(path));
}

/* The instrumented code of entry; NULL, with the reason counted, when it cannot be read or is not what ptest wrote. */
static char *ptest_read_instrumented(const ptest_entry *entry)
{
	size_t length;
	char *code = ptest_read_file(entry->instrumented, &length);

	if (!code) {
		ptest_skip(PTEST_UNREADABLE, entry);
		return NULL;
	}
	if (length != entry->instrumented_length || XXH64(code, length, 0) != entry->instrumented_hash) {
		free(code);
		ptest_skip(PTEST_MISMATCH, entry);
		return NULL;
	}
	return code;
}

/*
 * A file of the map that php has opened with its own plain file wrapper. php's reader, sizer and closer are put
 * behind these, so that php opens, names and closes the original exactly as without the extension, and only the
 * bytes it reads are decided here. The bytes live in malloc() memory: php's own heap then holds one version only,
 * the buffer php reads them into.
 */
typedef struct {
	void *stream;
	zend_stream_reader_t reader;
	zend_stream_fsizer_t fsizer;
	zend_stream_closer_t closer;
	const ptest_entry *entry;
	bool decided;
	/* php's reader failed on the original: php fails the read as it would without the extension. */
	bool failed;
	char *bytes;
	size_t length;
	size_t served;
} ptest_source;

/* Reads the original through php's reader, as php would, into malloc() memory. */
static bool ptest_read_original(ptest_source *source, size_t hint)
{
	size_t capacity = hint > 0 && hint < SIZE_MAX - 1 ? hint + 1 : 8192;
	size_t done = 0;
	char *buffer = malloc(capacity);

	if (!buffer) {
		return false;
	}
	for (;;) {
		ssize_t got;

		if (done == capacity) {
			char *larger = capacity < SIZE_MAX / 2 ? realloc(buffer, capacity * 2) : NULL;

			if (!larger) {
				free(buffer);
				return false;
			}
			buffer = larger;
			capacity *= 2;
		}
		got = source->reader(source->stream, buffer + done, capacity - done);
		if (got < 0) {
			free(buffer);
			return false;
		}
		if (got == 0) {
			break;
		}
		done += (size_t) got;
	}
	source->bytes = buffer;
	source->length = done;
	return true;
}

/*
 * Decides once what php reads: the instrumented code when the original is what ptest instrumented and the
 * instrumented code is what ptest wrote, the original otherwise. While the instrumented code is checked, both
 * versions are in malloc() memory.
 */
static void ptest_decide(ptest_source *source, size_t hint)
{
	const ptest_entry *entry = source->entry;
	char *code;

	source->decided = true;
	if (!ptest_read_original(source, hint)) {
		source->failed = true;
		return;
	}
	if (source->length != entry->original_length || XXH64(source->bytes, source->length, 0) != entry->original_hash) {
		/* The file changed after ptest instrumented it: what php read now is what runs. */
		ptest_skip(PTEST_CHANGED, entry);
		return;
	}
	code = ptest_read_instrumented(entry);
	if (!code) {
		return;
	}
	free(source->bytes);
	source->bytes = code;
	source->length = entry->instrumented_length;
	ptest_substituted++;
}

/* zend_stream_fixup() asks for the size first and allocates that much; the decision is taken here. */
static size_t ptest_source_fsizer(void *handle)
{
	ptest_source *source = handle;
	size_t size = source->fsizer(source->stream);

	if (size == (size_t) -1) {
		/* php gives up without reading when it cannot tell the size. */
		return size;
	}
	if (!source->decided) {
		ptest_decide(source, size);
	}
	return source->failed ? size : source->length;
}

static ssize_t ptest_source_reader(void *handle, char *buffer, size_t length)
{
	ptest_source *source = handle;
	size_t left;

	if (!source->decided) {
		ptest_decide(source, 0);
	}
	if (source->failed) {
		return -1;
	}
	left = source->length - source->served;
	if (length > left) {
		length = left;
	}
	memcpy(buffer, source->bytes + source->served, length);
	source->served += length;
	return (ssize_t) length;
}

static void ptest_source_closer(void *handle)
{
	ptest_source *source = handle;

	if (source->closer && source->stream) {
		source->closer(source->stream);
	}
	free(source->bytes);
	free(source);
}

static void ptest_take_over(zend_file_handle *handle, const ptest_entry *entry)
{
	ptest_source *source = calloc(1, sizeof(*source));

	if (!source) {
		/* Not enough memory for a few words: the original runs, as when the instrumented code cannot be read. */
		ptest_skip(PTEST_UNREADABLE, entry);
		return;
	}
	source->stream = handle->handle.stream.handle;
	source->reader = handle->handle.stream.reader;
	source->fsizer = handle->handle.stream.fsizer;
	source->closer = handle->handle.stream.closer;
	source->entry = entry;
	handle->handle.stream.handle = source;
	handle->handle.stream.reader = ptest_source_reader;
	handle->handle.stream.fsizer = ptest_source_fsizer;
	handle->handle.stream.closer = ptest_source_closer;
}

/*
 * Looks at a handle php has opened and not read yet. Nothing is opened, read or resolved here: which file it is
 * comes from what php reports (opened_path, the wrapper, the filters).
 */
static void ptest_adopt(zend_file_handle *handle)
{
	ptest_entry *entry = handle->opened_path ? zend_hash_find_ptr(&ptest_map, handle->opened_path) : NULL;
	const php_stream *stream;

	if (handle->type != ZEND_HANDLE_STREAM || handle->buf) {
		return;
	}
	if (handle->handle.stream.reader == (zend_stream_reader_t) _php_stream_read) {
		stream = handle->handle.stream.handle;
		if (stream->wrapper == &php_plain_files_wrapper && !stream->readfilters.head) {
			if (entry) {
				ptest_take_over(handle, entry);
			}
			return;
		}
	}
	/* A stream wrapper or filter of the user produces these bytes: they win. */
	if (!handle->opened_path && handle->filename) {
		entry = ptest_find_by_name(ZSTR_VAL(handle->filename));
	}
	if (entry) {
		ptest_skip(PTEST_WRAPPER, entry);
	}
}

static ssize_t ptest_stdio_reader(void *handle, char *buffer, size_t length)
{
	return (ssize_t) fread(buffer, 1, length, handle);
}

static size_t ptest_stdio_fsizer(void *handle)
{
	struct stat info;

	if (fstat(fileno(handle), &info) != 0) {
		return (size_t) -1;
	}
	return S_ISREG(info.st_mode) ? (size_t) info.st_size : 0;
}

static void ptest_stdio_closer(void *handle)
{
	if (handle && handle != stdin) {
		fclose(handle);
	}
}

/*
 * The SAPI opens the script it runs as a FILE * (sapi/cli/php_cli.c), named by the path php_execute_script() made
 * with symbolic links resolved. zend_stream_fixup() would turn it into a stream read with fread(); this does the same
 * (as zend_stream.c does), so that the script can be taken over like any other file of the map.
 */
static void ptest_adopt_primary(zend_file_handle *handle)
{
	FILE *fp = handle->handle.fp;
	ptest_entry *entry = handle->opened_path ? zend_hash_find_ptr(&ptest_map, handle->opened_path) : NULL;

	if (!entry || !fp || isatty(fileno(fp))) {
		return;
	}
	handle->type = ZEND_HANDLE_STREAM;
	handle->handle.stream.handle = fp;
	handle->handle.stream.isatty = 0;
	handle->handle.stream.reader = ptest_stdio_reader;
	handle->handle.stream.fsizer = ptest_stdio_fsizer;
	handle->handle.stream.closer = ptest_stdio_closer;
	ptest_take_over(handle, entry);
}

/*
 * The handle being compiled, innermost first. The open hook acts only on it, so that php's other uses of
 * zend_stream_open() (highlight_file(), php_strip_whitespace(), phar's own handles) are left alone.
 */
static zend_file_handle *ptest_compiling;

static zend_op_array *ptest_compile_file(zend_file_handle *handle, int type)
{
	zend_file_handle *volatile outer = ptest_compiling;
	zend_op_array *volatile op_array = NULL;

	if (!handle->buf) {
		if (handle->type == ZEND_HANDLE_STREAM) {
			/* include_once, require_once and spl_autoload() open the file before they compile it. */
			ptest_adopt(handle);
		} else if (handle->type == ZEND_HANDLE_FP && handle->primary_script) {
			ptest_adopt_primary(handle);
		}
	}
	ptest_compiling = handle;
	zend_try {
		op_array = ptest_next_compile_file(handle, type);
	} zend_catch {
		ptest_compiling = outer;
		zend_bailout();
	} zend_end_try();
	ptest_compiling = outer;
	return op_array;
}

/* php opens the file itself, exactly as without the extension; only a successful open is looked at. */
static zend_result ptest_stream_open(zend_file_handle *handle)
{
	zend_result result = ptest_next_stream_open(handle);

	if (result == SUCCESS && handle == ptest_compiling) {
		ptest_adopt(handle);
	}
	return result;
}

ZEND_BEGIN_ARG_WITH_RETURN_TYPE_INFO_EX(arginfo_ptest_status, 0, 0, IS_ARRAY, 0)
ZEND_END_ARG_INFO()

ZEND_BEGIN_ARG_WITH_RETURN_TYPE_INFO_EX(arginfo_ptest_skipped, 0, 0, IS_LONG, 0)
ZEND_END_ARG_INFO()

ZEND_BEGIN_ARG_WITH_RETURN_TYPE_INFO_EX(arginfo_ptest_first, 0, 1, IS_STRING, 1)
	ZEND_ARG_TYPE_INFO(0, what, IS_LONG, 0)
ZEND_END_ARG_INFO()

/* Bits of Ptest\Internal\Coverage::skipped(). */
#define PTEST_SKIPPED_WRAPPER 1
#define PTEST_SKIPPED_UNAVAILABLE 2

/*
 * Ptest\Internal\Coverage::skipped(): which kinds of skip this process has had, as bits. A plain integer, so that
 * the worker can ask before every reply without building anything the script could see.
 */
static ZEND_METHOD(Ptest_Internal_Coverage, skipped)
{
	zend_long bits = 0;

	ZEND_PARSE_PARAMETERS_NONE();
	if (ptest_skipped[PTEST_WRAPPER] > 0) {
		bits |= PTEST_SKIPPED_WRAPPER;
	}
	if (ptest_skipped[PTEST_UNREADABLE] > 0 || ptest_skipped[PTEST_MISMATCH] > 0) {
		bits |= PTEST_SKIPPED_UNAVAILABLE;
	}
	RETURN_LONG(bits);
}

/*
 * Ptest\Internal\Coverage::first($what): "<reason>\0<original path>" of the first skip of the kind $what (one bit of
 * skipped()) in this process, or null.
 */
static ZEND_METHOD(Ptest_Internal_Coverage, first)
{
	zend_long what;
	ptest_reason reason;
	const char *original;

	ZEND_PARSE_PARAMETERS_START(1, 1)
		Z_PARAM_LONG(what)
	ZEND_PARSE_PARAMETERS_END();
	if (what == PTEST_SKIPPED_WRAPPER) {
		reason = PTEST_WRAPPER;
		original = ptest_first_skipped[PTEST_WRAPPER];
	} else if (what == PTEST_SKIPPED_UNAVAILABLE) {
		reason = ptest_first_unavailable_reason;
		original = ptest_first_unavailable;
	} else {
		RETURN_NULL();
	}
	if (!original) {
		RETURN_NULL();
	}
	RETURN_STR(zend_string_concat3(ptest_reason_names[reason], strlen(ptest_reason_names[reason]), "", 1, original,
		strlen(original)));
}

/*
 * Ptest\Internal\Coverage::status(): how many files were substituted, and for each reason how many were not and
 * the first of them, so that ptest can tell the run about them.
 */
static ZEND_METHOD(Ptest_Internal_Coverage, status)
{
	zval skipped;

	ZEND_PARSE_PARAMETERS_NONE();
	array_init(return_value);
	add_assoc_long(return_value, "substituted", ptest_substituted);
	array_init(&skipped);
	for (int reason = 0; reason < PTEST_REASONS; reason++) {
		zval detail;

		array_init(&detail);
		add_assoc_long(&detail, "count", ptest_skipped[reason]);
		if (ptest_first_skipped[reason]) {
			add_assoc_string(&detail, "first", ptest_first_skipped[reason]);
		} else {
			add_assoc_null(&detail, "first");
		}
		add_assoc_zval(&skipped, ptest_reason_names[reason], &detail);
	}
	add_assoc_zval(return_value, "skipped", &skipped);
}

static const zend_function_entry ptest_coverage_methods[] = {
	ZEND_ME(Ptest_Internal_Coverage, status, arginfo_ptest_status, ZEND_ACC_PUBLIC | ZEND_ACC_STATIC)
	ZEND_ME(Ptest_Internal_Coverage, skipped, arginfo_ptest_skipped, ZEND_ACC_PUBLIC | ZEND_ACC_STATIC)
	ZEND_ME(Ptest_Internal_Coverage, first, arginfo_ptest_first, ZEND_ACC_PUBLIC | ZEND_ACC_STATIC)
	ZEND_FE_END
};

static void ptest_register_coverage_class(void)
{
	zend_class_entry ce;

	INIT_NS_CLASS_ENTRY(ce, "Ptest\\Internal", "Coverage", ptest_coverage_methods);
	ptest_coverage_ce = zend_register_internal_class(&ce);
	ptest_coverage_ce->ce_flags |= ZEND_ACC_FINAL;
	zend_declare_property_string(ptest_coverage_ce, "hits", sizeof("hits") - 1, "", ZEND_ACC_PUBLIC | ZEND_ACC_STATIC);
}

/* A boolean php setting as php's configuration (php.ini and -d) gives it, before the module that owns it starts. */
static bool ptest_config_bool(const char *name, bool fallback)
{
	char *value;
	zend_string *text;
	bool result;

	if (cfg_get_string(name, &value) == FAILURE) {
		return fallback;
	}
	text = zend_string_init(value, strlen(value), 1);
	result = zend_ini_parse_bool(text);
	zend_string_release(text);
	return result;
}

static PHP_MINIT_FUNCTION(ptest)
{
	const char *map;

	(void) type;
	REGISTER_INI_ENTRIES();
	map = INI_STR("ptest.map");
	if (!map || !*map) {
		return SUCCESS;
	}
	/*
	 * ptest checks these before it starts the workers; the extension checks them again for a php started some
	 * other way. Failing the startup keeps the script from running without its instrumented code.
	 */
	if (strcmp(sapi_module.name, "cli") != 0) {
		/* Other SAPIs (cgi among them) use OPcache whatever opcache.enable_cli says. */
		zend_error(E_CORE_WARNING, "ptest: ptest.map works only with the cli SAPI, not %s", sapi_module.name);
		return FAILURE;
	}
	if (ptest_config_bool("opcache.enable", true) && ptest_config_bool("opcache.enable_cli", false)) {
		/* OPcache would keep the compiled instrumented code under the original path, past the run. */
		zend_error(E_CORE_WARNING, "ptest: ptest.map does not work while opcache.enable_cli is on");
		return FAILURE;
	}
	if (!ptest_parse_records(INI_STR("ptest.records"))) {
		zend_error(E_CORE_WARNING, "ptest: ptest.records must be an integer from 0 to %zu", PTEST_MAX_RECORDS);
		return FAILURE;
	}
	if (!ptest_set_report(INI_STR("ptest.report"))) {
		zend_error(E_CORE_WARNING, "ptest: cannot resolve ptest.report %s: %s", INI_STR("ptest.report"), strerror(errno));
		return FAILURE;
	}
	zend_hash_init(&ptest_map, 0, NULL, ptest_entry_free, 1);
	ptest_map_ready = true;
	if (!ptest_load_map(map)) {
		/* php does not promise MSHUTDOWN after a failed MINIT. */
		zend_hash_destroy(&ptest_map);
		ptest_map_ready = false;
		free(ptest_report);
		ptest_report = NULL;
		return FAILURE;
	}
	ptest_register_coverage_class();
	/*
	 * Installed last, so that this hook runs before the ones of the modules started earlier (phar) and hands them
	 * the handle untouched for every file that is not in the map.
	 */
	ptest_next_compile_file = zend_compile_file;
	zend_compile_file = ptest_compile_file;
	ptest_next_stream_open = zend_stream_open_function;
	zend_stream_open_function = ptest_stream_open;
	return SUCCESS;
}

static PHP_MSHUTDOWN_FUNCTION(ptest)
{
	(void) type;
	/* Only when still ours: a module that wrapped them later restores them to ours itself. */
	if (ptest_next_compile_file && zend_compile_file == ptest_compile_file) {
		zend_compile_file = ptest_next_compile_file;
	}
	if (ptest_next_stream_open && zend_stream_open_function == ptest_stream_open) {
		zend_stream_open_function = ptest_next_stream_open;
	}
	if (ptest_map_ready) {
		zend_hash_destroy(&ptest_map);
		ptest_map_ready = false;
	}
	free(ptest_report);
	ptest_report = NULL;
	UNREGISTER_INI_ENTRIES();
	return SUCCESS;
}

/*
 * The record store exists before any PHP file runs, the user's auto_prepend_file included. It is a string of
 * NUL bytes allocated once, so that instrumented code writing "1" at an offset does not grow php's memory.
 */
static PHP_RINIT_FUNCTION(ptest)
{
	zend_string *hits;
	zval value;

	(void) type;
	(void) module_number;
	if (!ptest_coverage_ce) {
		return SUCCESS;
	}
	ptest_compiling = NULL;
	hits = zend_string_alloc((size_t) ptest_records, 0);
	memset(ZSTR_VAL(hits), 0, (size_t) ptest_records + 1);
	ZVAL_STR(&value, hits);
	zend_update_static_property(ptest_coverage_ce, "hits", sizeof("hits") - 1, &value);
	zval_ptr_dtor(&value);
	return SUCCESS;
}

zend_module_entry ptest_module_entry = {
	STANDARD_MODULE_HEADER,
	"ptest",
	NULL,
	PHP_MINIT(ptest),
	PHP_MSHUTDOWN(ptest),
	PHP_RINIT(ptest),
	NULL,
	NULL,
	PHP_PTEST_VERSION,
	STANDARD_MODULE_PROPERTIES
};

#ifdef COMPILE_DL_PTEST
ZEND_GET_MODULE(ptest)
#endif
