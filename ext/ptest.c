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
#include "main/php_main.h"
#include "main/php_streams.h"
#include "main/php_globals.h"
#include "main/php_variables.h"
#include "php_ptest.h"

/* The reader php gives a file opened as a stream: PHP 8.6 renamed _php_stream_read() to php_stream_read(). */
#if PHP_VERSION_ID >= 80600
#define PTEST_STREAM_READ php_stream_read
#else
#define PTEST_STREAM_READ _php_stream_read
#endif

/* php installs xxhash.h with its headers; inlined, so the extension does not depend on ext/hash's symbols. */
#define XXH_INLINE_ALL
#include "ext/hash/xxhash/xxhash.h"
/* SHA-256 of ext/hash, which every php has built in and exports. */
#include "ext/hash/php_hash.h"
#include "ext/hash/php_hash_sha.h"

#include <errno.h>
#include <fcntl.h>
#include <stdio.h>
#include <string.h>
#include <pthread.h>
#include <sys/mman.h>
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

/*
 * Why a file of the map was not compiled from its instrumented code (docs/spec/extension.md, 差し替え). The last two
 * stop php (ptest_stop); their counts are seen only by the dying process.
 */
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
/* Points into the map, which lives until the module shuts down. */
static const char *ptest_first_skipped[PTEST_REASONS];
/* Node's child stderr is a socket, not a FIFO. Carry the request's report in its atomic record. */
static bool ptest_browser_request;
static const char *ptest_browser_path;
static ptest_reason ptest_browser_reason;

static HashTable ptest_map;
static bool ptest_map_ready;
static zend_long ptest_records;
static zend_class_entry *ptest_coverage_ce;
static zend_op_array *(*ptest_next_compile_file)(zend_file_handle *file_handle, int type);
static zend_result (*ptest_next_stream_open)(zend_file_handle *handle);

static void ptest_hits_after_fork(void);
static void ptest_install_hit_writes(void);
static void ptest_remove_hit_writes(void);

PHP_INI_BEGIN()
	PHP_INI_ENTRY("ptest.map", "", PHP_INI_SYSTEM, NULL)
	PHP_INI_ENTRY("ptest.records", "0", PHP_INI_SYSTEM, NULL)
	PHP_INI_ENTRY("ptest.mutate", "0", PHP_INI_SYSTEM, NULL)
	PHP_INI_ENTRY("ptest.hits_file", "", PHP_INI_SYSTEM, NULL)
	/* Another process (docs/spec/processes.md): the directory where ptest puts its map, and the value of the test. */
	PHP_INI_ENTRY("ptest.share", "", PHP_INI_SYSTEM, NULL)
	PHP_INI_ENTRY("ptest.tag", "", PHP_INI_SYSTEM, NULL)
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

/* Adds the entries of a map text from `start`. Reports (when `path`) and fails on anything a map should not contain. */
static bool ptest_parse_entries(char *text, size_t length, size_t start, const char *path)
{
	char *fields[PTEST_FIELDS];
	int count = 0;

	if (length > 0 && text[length - 1] != '\0') {
		if (path) {
			zend_error(E_CORE_WARNING, "ptest: the map %s does not end with a NUL byte", path);
		}
		return false;
	}
	for (size_t i = start; i < length; i++) {
		if (text[i] != '\0') {
			continue;
		}
		fields[count++] = text + start;
		start = i + 1;
		if (count == PTEST_FIELDS) {
			if (!ptest_add_entry(fields)) {
				if (path) {
					zend_error(E_CORE_WARNING, "ptest: the map %s has an invalid entry for %s", path, fields[0]);
				}
				return false;
			}
			count = 0;
		}
	}
	if (count != 0) {
		if (path) {
			zend_error(E_CORE_WARNING, "ptest: the map %s ends in the middle of an entry", path);
		}
		return false;
	}
	return true;
}

/* Fails the startup on anything the map should not contain: running without the instrumented code must not go unnoticed. */
static bool ptest_load_map(const char *path)
{
	size_t length;
	char *text = ptest_read_file(path, &length);
	bool loaded;

	if (!text) {
		zend_error(E_CORE_WARNING, "ptest: cannot read the map %s: %s", path, strerror(errno));
		return false;
	}
	loaded = ptest_parse_entries(text, length, 0, path);
	free(text);
	return loaded;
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
 * Writes one line for ptest on the standard error, with write() and only while that is still the pipe ptest started
 * the process with (a file a test opened in its place is not touched). The path is preceded by its length, so that
 * the line can be read whatever the path contains. Nothing php or the script can see changes: no allocation, a stack
 * buffer, a write interrupted by a signal is retried and a short one continued, other failures are ignored. Returns
 * whether the whole line was written (a line longer than the buffer is not written).
 */
static bool ptest_tell(const char *what, const char *original)
{
	struct stat stderr_stat;
	char line[MAXPATHLEN + 128];
	int length;
	size_t written = 0;

	if (fstat(STDERR_FILENO, &stderr_stat) != 0 || !S_ISFIFO(stderr_stat.st_mode)) {
		return false;
	}
	length = snprintf(line, sizeof(line), "ptest-extension: %s %zu:%s\n", what, strlen(original), original);
	if (length <= 0 || (size_t) length >= sizeof(line)) {
		return false;
	}
	while (written < (size_t) length) {
		ssize_t done = write(STDERR_FILENO, line + written, (size_t) length - written);

		if (done < 0 && errno == EINTR) {
			continue;
		}
		if (done <= 0) {
			return false;
		}
		written += (size_t) done;
	}
	return true;
}

/* The process that last told ptest of a read through a wrapper or filter: each process tells it once. */
static pid_t ptest_told_wrapper;

/*
 * Thread-safe php (docs/spec/extension.md, スレッド): a test may start threads (the parallel extension), each running
 * a request of its own while the hooks, the handlers and the extension's state stay those of the process. In any
 * thread but the one that started the module (in a forked process, the thread that forked), the extension does
 * nothing: php compiles the original files, nothing is recorded and no mutant is switched, and the records of the
 * first thread are left alone. Code compiled in the first thread and copied to another (a closure) still runs
 * instrumented there: what it writes goes to that thread's own static properties of the record class, which nothing
 * reads, and the extension's functions it calls do nothing. The first request of such a thread tells ptest, once per
 * process.
 * A php that is not thread-safe gets none of this: PTEST_ELSEWHERE() is the constant 0.
 */
#ifdef ZTS
#include <stdatomic.h>

static TSRM_TLS bool ptest_first_thread TSRM_TLS_MODEL_ATTR;
/* The process that last told ptest of a thread. Threads start their requests at the same time. */
static _Atomic pid_t ptest_told_thread;
#define PTEST_ELSEWHERE() UNEXPECTED(!ptest_first_thread)

static void ptest_tell_thread(void)
{
	pid_t self = getpid();
	pid_t told = atomic_load(&ptest_told_thread);

	/* Only one thread tells; if it cannot tell ptest yet, the next thread to start a request tries again. */
	if (told != self && atomic_compare_exchange_strong(&ptest_told_thread, &told, self) && !ptest_tell("thread", "")) {
		atomic_store(&ptest_told_thread, told);
	}
}
#else
#define PTEST_ELSEWHERE() 0
#endif

static void ptest_skip(ptest_reason reason, const ptest_entry *entry)
{
	if (ptest_browser_request && reason != PTEST_CHANGED && (!ptest_browser_path || reason != PTEST_WRAPPER)) {
		ptest_browser_path = entry->original;
		ptest_browser_reason = reason;
	}
	if (ptest_skipped[reason]++ == 0) {
		ptest_first_skipped[reason] = entry->original;
	}
	/*
	 * A read through a wrapper or filter of the user runs the file uninstrumented; ptest tells the run once. Told
	 * on the standard error rather than in a reply, so that it arrives even if the process then ends without one.
	 */
	if (reason == PTEST_WRAPPER && ptest_told_wrapper != getpid() && ptest_tell("wrapper", entry->original)) {
		/* Only once told in full: a process that could not tell ptest yet tells it at the next such read. */
		ptest_told_wrapper = getpid();
	}
}

/*
 * The instrumented code of entry cannot be used although php read the original itself and it is what ptest
 * instrumented (docs/spec/extension.md, 差し替え, condition 4). Running the original would leave its lines out of the
 * coverage without anyone knowing, so php is stopped here, before any of the file runs.
 *
 * First one line on the standard error (ptest_tell): ptest reads it even from a forked child or when the script
 * swallows output. Then a fatal error: E_ERROR cannot be handled by set_error_handler() nor turned into an exception,
 * and php ends with status 255 whatever display_errors and log_errors say.
 *
 * The fatal error bails out from inside the reader or the sizer, during zend_stream_fixup(). What that relies on:
 * - the handle is not yet in CG(open_files): open_file_for_scanning() adds it only after zend_stream_fixup()
 *   succeeds (Zend/zend_language_scanner.l), so nothing at request end closes it a second time;
 * - the stream php opened is a registered resource, closed with the other resources at request end;
 * - what the extension read is freed before the error is raised (ptest_decide());
 * - ptest_compile_file()'s zend_try restores the handle being compiled on bailout, at every nesting level;
 * - the small ptest_source attached to the handle is deliberately left to the end of the process, since the
 *   handle's closer is not called after the bailout.
 * This was verified with an AddressSanitizer build and with the system allocator (USE_ZEND_ALLOC=0) over the
 * include routes (include, require, the _once forms, autoloading, nested includes, the script itself, shutdown
 * functions, destructors, output callbacks, fibers, a forked child), not inferred from what php does elsewhere.
 */
ZEND_COLD ZEND_NORETURN static void ptest_stop(ptest_reason reason, const ptest_entry *entry)
{
	char what[32];

	ptest_skip(reason, entry);
	snprintf(what, sizeof(what), "unavailable %s", ptest_reason_names[reason]);
	(void) ptest_tell(what, entry->original);
	zend_error_noreturn(E_ERROR,
		"ptest: the instrumented code of %s cannot be used (%s); php is stopped so that the file does not run uninstrumented",
		entry->original, ptest_reason_names[reason]);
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
 * The file of the map that a name points to, by its text alone: normalised without resolving symbolic links
 * (CWD_EXPAND), so that neither the file system nor a stream wrapper of the user is asked. Used only to count a read
 * through a wrapper when php did not report the path it opened.
 *
 * A relative name without a scheme is taken against the working directory: php resolves the name of an include
 * through the include_path and the script's directory before it opens it, so a name still relative here is one php
 * could not resolve, and the wrapper opens it from the working directory. The relative part after "/resource=" of a
 * php://filter/ name is not looked up: php does not resolve it before the filter opens it, which may find it through
 * the include_path, and a notice naming a file that was never read through a wrapper would be wrong. Names that match
 * only once symbolic links are resolved go uncounted.
 */
static ptest_entry *ptest_find_by_name(const char *name)
{
	char path[MAXPATHLEN];
	size_t scheme;
	bool relative_allowed = true;

	/* php://filter opens the path after "/resource=" (ext/standard/php_fopen_wrapper.c). */
	while (strncasecmp(name, "php://filter/", 13) == 0) {
		const char *resource = strstr(name + 6, "/resource=");

		if (!resource) {
			return NULL;
		}
		name = resource + 10;
		relative_allowed = false;
	}
	scheme = ptest_scheme_length(name);
	if (scheme) {
		relative_allowed = false;
		if (scheme != 7 || strncasecmp(name, "file://", 7) != 0) {
			return NULL;
		}
		name += 7;
		/* php's plain wrapper takes file://localhost/... as the local path (main/streams/streams.c). */
		if (strncasecmp(name, "localhost/", 10) == 0) {
			name += 9;
		}
	}
	if ((!relative_allowed && !IS_ABSOLUTE_PATH(name, strlen(name)))
		|| !expand_filepath_with_mode(name, path, NULL, 0, CWD_EXPAND)) {
		return NULL;
	}
	return zend_hash_str_find_ptr(&ptest_map, path, strlen(path));
}

/* The instrumented code of entry; NULL, with the reason set, when it cannot be read or is not what ptest wrote. */
static char *ptest_read_instrumented(const ptest_entry *entry, ptest_reason *reason)
{
	size_t length;
	char *code = ptest_read_file(entry->instrumented, &length);

	if (!code) {
		*reason = PTEST_UNREADABLE;
		return NULL;
	}
	if (length != entry->instrumented_length || XXH64(code, length, 0) != entry->instrumented_hash) {
		free(code);
		*reason = PTEST_MISMATCH;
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
 * instrumented code is what ptest wrote, the original when it changed after ptest instrumented it. When the
 * instrumented code cannot be used, php is stopped. While the instrumented code is checked, both versions are in
 * malloc() memory.
 */
static void ptest_decide(ptest_source *source, size_t hint)
{
	const ptest_entry *entry = source->entry;
	ptest_reason reason;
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
	code = ptest_read_instrumented(entry, &reason);
	if (!code) {
		free(source->bytes);
		source->bytes = NULL;
		source->length = 0;
		ptest_stop(reason, entry);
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
		/* Not enough memory for a few words: the instrumented code cannot be read either. */
		ptest_stop(PTEST_UNREADABLE, entry);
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
	if (handle->handle.stream.reader == (zend_stream_reader_t) PTEST_STREAM_READ) {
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
	zend_file_handle *volatile outer;
	zend_op_array *volatile op_array = NULL;

	if (PTEST_ELSEWHERE()) {
		return ptest_next_compile_file(handle, type);
	}
	outer = ptest_compiling;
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

	if (result == SUCCESS && !PTEST_ELSEWHERE() && handle == ptest_compiling) {
		ptest_adopt(handle);
	}
	return result;
}

ZEND_BEGIN_ARG_WITH_RETURN_TYPE_INFO_EX(arginfo_ptest_status, 0, 0, IS_ARRAY, 0)
ZEND_END_ARG_INFO()

/*
 * Ptest\Internal\Coverage::status(): how many files were substituted, and for each reason how many were not and
 * the first of them, so that ptest can tell the run about them.
 */
static ZEND_METHOD(Ptest_Internal_Coverage, status)
{
	zval skipped;
	/* Outside the first thread, nothing was substituted or skipped there: the counts are 0. */
	bool elsewhere = PTEST_ELSEWHERE();

	ZEND_PARSE_PARAMETERS_NONE();
	array_init(return_value);
	add_assoc_long(return_value, "substituted", elsewhere ? 0 : ptest_substituted);
	array_init(&skipped);
	for (int reason = 0; reason < PTEST_REASONS; reason++) {
		zval detail;

		array_init(&detail);
		add_assoc_long(&detail, "count", elsewhere ? 0 : ptest_skipped[reason]);
		if (!elsewhere && ptest_first_skipped[reason]) {
			add_assoc_string(&detail, "first", ptest_first_skipped[reason]);
		} else {
			add_assoc_null(&detail, "first");
		}
		add_assoc_zval(&skipped, ptest_reason_names[reason], &detail);
	}
	add_assoc_zval(return_value, "skipped", &skipped);
}

/*
 * Mutant switching for ptest mutate (docs/notes/mutation-measurements.md). The instrumented code wraps one operand of
 * each operator that has mutants in Coverage::m(N, operand), which returns the operand. The operator itself stays where
 * it was written; when mutant N (or N + 1, the second replacement of a comparison) is the active one, the operator's
 * instruction is carried out as the replacement operator by a user opcode handler, in the user's frame at the
 * operator's instruction, so that errors, their lines and traces are those of the replacement written in place.
 *
 * Arithmetic and comparison: m() finds the instruction that reads its result (the next one) and arms it.
 * The handlers are installed only when ptest.mutate is set.
 *
 * Conditions (the operands of &&, ||, and, or): the instrumented code wraps each in Coverage::k(T, F, condition),
 * which gets the condition already evaluated and gives && or || true when mutant T is active, false when mutant F is,
 * and the value itself otherwise, so that the operator short-circuits on the replaced value.
 */
static zend_long ptest_active;
/*
 * While recording (Coverage::record()), the mutants whose operator ran, for Coverage::operators(). An arithmetic or
 * comparison operator is recorded by m() (both numbers of a comparison with two replacements), as it runs right
 * after m(); a condition by k(), once it has been evaluated.
 */
static bool ptest_recording;
static HashTable ptest_ran;
/* How many times the active mutant's operator ran since the last Coverage::executed(). */
static zend_long ptest_executed;

static void ptest_record(zend_long mutant)
{
	zend_hash_index_add_empty_element(&ptest_ran, (zend_ulong) mutant);
}
/* An operator instruction m() armed, to be carried out by ptest_operator(). */
typedef struct {
	const zend_op *op;
	const zend_execute_data *ex;
	/* The replacement (1 or 2), or 0 for the operator itself. */
	int variant;
	/* The mutant of the replacement (with variant 1 or 2). */
	zend_long mutant;
	/* The result of m() is op1 of the instruction where the source has it on the right (see m()). */
	bool swapped;
	/* php, given the operator written in place as *, would exchange its operands (see m()). */
	bool native_swap;
} ptest_arm;
/*
 * The instruction armed by m() runs right after it, but php may run user code in between (a VM interrupt after the
 * call, such as an asynchronous signal handler), which may arm another: hence a stack.
 */
#define PTEST_ARMS 64
static ptest_arm ptest_arms[PTEST_ARMS];
/*
 * How many arms the stack holds. On a thread-safe php it is the thread's own: m() arms only in the first thread, so in
 * the others it stays 0 and ptest_operator() never reads the stack the first thread is changing.
 */
#ifdef ZTS
static TSRM_TLS int ptest_armed TSRM_TLS_MODEL_ATTR;
#else
static int ptest_armed;
#endif
static bool ptest_operators_installed;
static user_opcode_handler_t ptest_previous[256];
static const uint8_t ptest_operators[] = {
	ZEND_ADD, ZEND_SUB, ZEND_MUL, ZEND_DIV, ZEND_MOD, ZEND_POW,
	ZEND_IS_EQUAL, ZEND_IS_NOT_EQUAL, ZEND_IS_IDENTICAL, ZEND_IS_NOT_IDENTICAL,
	ZEND_IS_SMALLER, ZEND_IS_SMALLER_OR_EQUAL,
};

static int ptest_variants(uint8_t opcode)
{
	return opcode == ZEND_IS_SMALLER || opcode == ZEND_IS_SMALLER_OR_EQUAL ? 2 : 1;
}

static bool ptest_is_operator(uint8_t opcode)
{
	for (size_t i = 0; i < sizeof(ptest_operators); i++) {
		if (ptest_operators[i] == opcode) {
			return true;
		}
	}
	return false;
}

static bool ptest_reads(uint8_t type, znode_op node, const zend_op *call)
{
	return (type & (IS_TMP_VAR | IS_VAR)) && node.var == call->result.var;
}

/*
 * The operand type php would give the right operand of an operator written in place, from how the instrumented code
 * passes it to m() (the instruction before the call sends the second argument). php exchanges the operands of a
 * commutative instruction such as MUL when op1's type is lower than op2's, and the result of m() is always a VAR, so
 * the * written in place may have its operands in the other order: the value is the same, but not the operand types
 * named by a TypeError ("Unsupported operand types: array * int") nor the order of the warnings about them.
 */
static uint8_t ptest_native_type(const zend_op *call)
{
	const zend_op *send = call - 1;

	while (send->opcode == ZEND_EXT_FCALL_BEGIN) {
		send--;
	}
	switch (send->opcode) {
		case ZEND_SEND_VAL: case ZEND_SEND_VAL_EX: case ZEND_SEND_VAR: case ZEND_SEND_VAR_EX:
			return send->op1_type;
		case ZEND_SEND_FUNC_ARG:
			/* A property, static property or array element: fetched for reading in place, it is a TMP. */
			return IS_TMP_VAR;
	}
	return IS_VAR;
}

static void ptest_native_mul(const ptest_arm *arm, zval *result, zval *left, zval *right)
{
	if (arm->native_swap) {
		mul_function(result, right, left);
	} else {
		mul_function(result, left, right);
	}
}

static ZEND_COLD ZEND_NORETURN void ptest_not_found(zend_long first)
{
	zend_error_noreturn(E_ERROR, "ptest: the operator of mutant " ZEND_LONG_FMT " was not found", first);
}

ZEND_BEGIN_ARG_WITH_RETURN_TYPE_INFO_EX(arginfo_ptest_m, 0, 2, IS_MIXED, 0)
	ZEND_ARG_TYPE_INFO(0, first, IS_LONG, 0)
	ZEND_ARG_TYPE_INFO(0, value, IS_MIXED, 0)
ZEND_END_ARG_INFO()

static ZEND_METHOD(Ptest_Internal_Coverage, m)
{
	zend_long first;
	zval *value;

	ZEND_PARSE_PARAMETERS_START(2, 2)
		Z_PARAM_LONG(first)
		Z_PARAM_ZVAL(value)
	ZEND_PARSE_PARAMETERS_END();
	if (!PTEST_ELSEWHERE() && first > 0 && ptest_operators_installed) {
		const zend_execute_data *caller = EX(prev_execute_data);
		const zend_op *call = caller->opline;
		const zend_op *next = call + 1;
		bool active = ptest_active >= first && ptest_active - first < 2;
		int variant = active ? (int) (ptest_active - first) + 1 : 0;
		bool in_op1;
		bool in_op2;

		while (next->opcode == ZEND_EXT_FCALL_END) {
			next++;
		}
		if (UNEXPECTED(ptest_recording)) {
			ptest_record(first);
			if (ptest_variants(next->opcode) == 2) {
				ptest_record(first + 1);
			}
		}
		in_op1 = call->result_type != IS_UNUSED && ptest_reads(next->op1_type, next->op1, call);
		in_op2 = call->result_type != IS_UNUSED && ptest_reads(next->op2_type, next->op2, call);
		if (active && variant > ptest_variants(next->opcode)) {
			active = false;
			variant = 0;
		}
		if (active) {
			ptest_executed++;
		}
		/*
		 * A * whose mutant is not active is armed as well, to be carried out with its operands in the order php
		 * gives them to the * written in place (see ptest_native_type()).
		 */
		if (!active && !(next->opcode == ZEND_MUL && (in_op1 || in_op2))) {
			RETURN_COPY_DEREF(value);
		}
		if (!ptest_is_operator(next->opcode) || !(in_op1 || in_op2)) {
			ptest_not_found(ptest_active);
		}
		while (ptest_armed > 0) {
			const ptest_arm *top = &ptest_arms[ptest_armed - 1];
			const zend_execute_data *outer = caller->prev_execute_data;

			/*
			 * An operator armed earlier in this frame (or in a frame since unwound that had the same address) that
			 * never ran: its handler was not called, as when an asynchronous signal handler threw between m() and the
			 * operator. For the active mutant, that must not pass for a survived one; an inactive * computes what
			 * php does without it, so it is dropped.
			 */
			if (top->ex == caller) {
				if (top->variant != 0) {
					ptest_not_found(top->mutant);
				}
				ptest_armed--;
				continue;
			}
			while (outer && outer != top->ex) {
				outer = outer->prev_execute_data;
			}
			if (outer) {
				break;
			}
			/* Its frame is gone: an exception thrown in between unwound it. */
			ptest_armed--;
		}
		if (ptest_armed == PTEST_ARMS) {
			/* Only arms the stack has kept for frames still running: an inactive * is computed by php instead. */
			if (variant == 0) {
				RETURN_COPY_DEREF(value);
			}
			ptest_not_found(ptest_active);
		}
		ptest_arm *arm = &ptest_arms[ptest_armed++];
		arm->op = next;
		arm->ex = caller;
		arm->variant = variant;
		arm->mutant = first + variant - 1;
		/*
		 * The wrapped operand is the right one of the source. php compiles > and >= as < and <= with the operands
		 * exchanged, which the replacements below take into account; for the other operators, the result of m() in
		 * op1 means php exchanged the operands of a commutative instruction (MUL, the equality ones) because of
		 * their types, and the replacement has to be computed the other way.
		 */
		arm->swapped = next->opcode != ZEND_IS_SMALLER && next->opcode != ZEND_IS_SMALLER_OR_EQUAL && in_op1;
		arm->native_swap = (in_op1 ? next->op2_type : next->op1_type) < ptest_native_type(call);
	}
	RETURN_COPY_DEREF(value);
}

ZEND_BEGIN_ARG_WITH_RETURN_TYPE_INFO_EX(arginfo_ptest_k, 0, 3, IS_MIXED, 0)
	ZEND_ARG_TYPE_INFO(0, truthy, IS_LONG, 0)
	ZEND_ARG_TYPE_INFO(0, falsy, IS_LONG, 0)
	ZEND_ARG_TYPE_INFO(0, value, IS_MIXED, 0)
ZEND_END_ARG_INFO()

/*
 * A condition, already evaluated: true when mutant `truthy` is the active one, false when mutant `falsy` is (0: no such
 * mutant), the value itself otherwise. The replaced value is still converted to bool first, as the && or || around it
 * would have done, so that what the conversion does besides giving a value (the warning for NAN, an object's cast
 * handler) still happens.
 */
static ZEND_METHOD(Ptest_Internal_Coverage, k)
{
	zend_long truthy;
	zend_long falsy;
	zval *value;

	ZEND_PARSE_PARAMETERS_START(3, 3)
		Z_PARAM_LONG(truthy)
		Z_PARAM_LONG(falsy)
		Z_PARAM_ZVAL(value)
	ZEND_PARSE_PARAMETERS_END();
	if (PTEST_ELSEWHERE()) {
		RETURN_COPY_DEREF(value);
	}
	if (UNEXPECTED(ptest_recording)) {
		if (truthy > 0) {
			ptest_record(truthy);
		}
		if (falsy > 0) {
			ptest_record(falsy);
		}
	}
	if (ptest_active > 0 && (ptest_active == truthy || ptest_active == falsy)) {
		ptest_executed++;
		(void) zend_is_true(value);
		RETURN_BOOL(ptest_active == truthy);
	}
	RETURN_COPY_DEREF(value);
}

ZEND_BEGIN_ARG_WITH_RETURN_TYPE_INFO_EX(arginfo_ptest_mutant, 0, 1, IS_VOID, 0)
	ZEND_ARG_TYPE_INFO(0, mutant, IS_LONG, 0)
ZEND_END_ARG_INFO()

static ZEND_METHOD(Ptest_Internal_Coverage, mutant)
{
	zend_long mutant;

	(void) return_value;
	ZEND_PARSE_PARAMETERS_START(1, 1)
		Z_PARAM_LONG(mutant)
	ZEND_PARSE_PARAMETERS_END();
	if (PTEST_ELSEWHERE()) {
		return;
	}
	ptest_active = mutant;
}

ZEND_BEGIN_ARG_WITH_RETURN_TYPE_INFO_EX(arginfo_ptest_record, 0, 0, IS_VOID, 0)
ZEND_END_ARG_INFO()

/* Starts recording the mutants whose operator runs (see ptest_record()). */
static ZEND_METHOD(Ptest_Internal_Coverage, record)
{
	(void) return_value;
	ZEND_PARSE_PARAMETERS_NONE();
	if (!PTEST_ELSEWHERE() && !ptest_recording) {
		zend_hash_init(&ptest_ran, 64, NULL, NULL, 0);
		ptest_recording = true;
	}
}

ZEND_BEGIN_ARG_WITH_RETURN_TYPE_INFO_EX(arginfo_ptest_operators, 0, 0, IS_ARRAY, 0)
ZEND_END_ARG_INFO()

/* The mutants whose operator ran since the last call, while recording; the record is then cleared. */
static ZEND_METHOD(Ptest_Internal_Coverage, operators)
{
	zend_ulong mutant;

	ZEND_PARSE_PARAMETERS_NONE();
	array_init(return_value);
	if (PTEST_ELSEWHERE() || !ptest_recording) {
		return;
	}
	ZEND_HASH_FOREACH_NUM_KEY(&ptest_ran, mutant) {
		add_next_index_long(return_value, (zend_long) mutant);
	} ZEND_HASH_FOREACH_END();
	zend_hash_clean(&ptest_ran);
}

ZEND_BEGIN_ARG_WITH_RETURN_TYPE_INFO_EX(arginfo_ptest_executed, 0, 0, IS_LONG, 0)
ZEND_END_ARG_INFO()

/* How many times the active mutant's operator ran since the last call. */
static ZEND_METHOD(Ptest_Internal_Coverage, executed)
{
	zend_long count = PTEST_ELSEWHERE() ? 0 : ptest_executed;

	ZEND_PARSE_PARAMETERS_NONE();
	if (PTEST_ELSEWHERE()) {
		RETURN_LONG(0);
	}
	ptest_executed = 0;
	RETURN_LONG(count);
}

static zval *ptest_operand(zend_execute_data *execute_data, const zend_op *opline, uint8_t type, znode_op node)
{
	zval *value;

	if (type == IS_CONST) {
		return RT_CONSTANT(opline, node);
	}
	value = EX_VAR(node.var);
	if (type == IS_CV && Z_TYPE_P(value) == IS_UNDEF) {
		zend_error(E_WARNING, "Undefined variable $%s", ZSTR_VAL(EX(func)->op_array.vars[EX_VAR_TO_NUM(node.var)]));
		return &EG(uninitialized_zval);
	}
	return value;
}

static void ptest_free_operand(zval *value, uint8_t type)
{
	if (type & (IS_TMP_VAR | IS_VAR)) {
		zval_ptr_dtor_nogc(value);
	}
}



static int ptest_operator(zend_execute_data *execute_data)
{
	const zend_op *opline = EX(opline);
	zval *op1;
	zval *op2 = NULL;
	zval *result = EX_VAR(opline->result.var);
	ptest_arm arm;
	bool first;

	if (EXPECTED(ptest_armed == 0 || ptest_arms[ptest_armed - 1].op != opline
		|| ptest_arms[ptest_armed - 1].ex != execute_data)) {
		user_opcode_handler_t previous = ptest_previous[opline->opcode];
		return previous ? previous(execute_data) : ZEND_USER_OPCODE_DISPATCH;
	}
	arm = ptest_arms[--ptest_armed];
	first = arm.variant == 1;
	op1 = ptest_operand(execute_data, opline, opline->op1_type, opline->op1);
	if (!EG(exception)) {
		op2 = ptest_operand(execute_data, opline, opline->op2_type, opline->op2);
	}
	ZVAL_UNDEF(result);
	if (!EG(exception)) {
		/* A variable bound by reference holds an IS_REFERENCE; === and !== compare its type before its value. */
		zval *a = op1;
		zval *b = op2;

		ZVAL_DEREF(a);
		ZVAL_DEREF(b);
		if (arm.swapped) {
			zval *right = a;

			a = b;
			b = right;
		}
		switch (opline->opcode) {
			case ZEND_ADD: sub_function(result, a, b); break;
			case ZEND_SUB: add_function(result, a, b); break;
			case ZEND_MUL:
				if (arm.variant == 0) { ptest_native_mul(&arm, result, a, b); } else { div_function(result, a, b); }
				break;
			case ZEND_DIV:
			case ZEND_MOD:
			case ZEND_POW: ptest_native_mul(&arm, result, a, b); break;
			case ZEND_IS_EQUAL: is_not_equal_function(result, a, b); break;
			case ZEND_IS_NOT_EQUAL: is_equal_function(result, a, b); break;
			case ZEND_IS_IDENTICAL: is_not_identical_function(result, a, b); break;
			case ZEND_IS_NOT_IDENTICAL: is_identical_function(result, a, b); break;
			case ZEND_IS_SMALLER:
				if (first) { is_smaller_or_equal_function(result, a, b); } else { is_smaller_or_equal_function(result, b, a); }
				break;
			case ZEND_IS_SMALLER_OR_EQUAL:
				if (first) { is_smaller_function(result, a, b); } else { is_smaller_function(result, b, a); }
				break;
		}
	}
	ptest_free_operand(op1, opline->op1_type);
	if (op2) {
		ptest_free_operand(op2, opline->op2_type);
	} else if (opline->op2_type & (IS_TMP_VAR | IS_VAR)) {
		zval_ptr_dtor_nogc(EX_VAR(opline->op2.var));
	}
	if (EG(exception)) {
		zval_ptr_dtor_nogc(result);
		ZVAL_UNDEF(result);
		return ZEND_USER_OPCODE_CONTINUE;
	}
	EX(opline) = opline + 1;
	return ZEND_USER_OPCODE_CONTINUE;
}

static void ptest_install_operators(void)
{
	for (size_t i = 0; i < sizeof(ptest_operators); i++) {
		ptest_previous[ptest_operators[i]] = zend_get_user_opcode_handler(ptest_operators[i]);
		zend_set_user_opcode_handler(ptest_operators[i], ptest_operator);
	}
	ptest_operators_installed = true;
}

/* Only the handlers that are still ours go back to what was there before. */
static void ptest_remove_operators(void)
{
	if (!ptest_operators_installed) {
		return;
	}
	for (size_t i = 0; i < sizeof(ptest_operators); i++) {
		if (zend_get_user_opcode_handler(ptest_operators[i]) == ptest_operator) {
			zend_set_user_opcode_handler(ptest_operators[i], ptest_previous[ptest_operators[i]]);
		}
	}
	ptest_operators_installed = false;
}

/*
 * The records of branch sides (docs/spec/coverage-report.md, 分岐). Instrumented code calls these where a side is
 * decided inside an expression, where `Coverage::$hits[K] = 1` cannot stand. Each writes "1" at a key of the record
 * store, as the statement does, and returns the value it was given, so that the expression keeps its value.
 *
 * A side decided after a later test resumed a generator or fiber belongs to the test that started the decision: the
 * callers pass the test number they read from `Coverage::$t` when the decision started, and a side whose number is
 * not the current one is kept aside as late, for ptest's PHP library to send with the next result (late()).
 */
/* The late sides are 12 bytes each in late(): the test number (8 bytes) and the key (4 bytes), little-endian. */
#define PTEST_LATE_SIZE 12
static zend_string *ptest_shared_hits;
/* The slots of Coverage::$hits and Coverage::$t, found again for every request. */
static zval *ptest_hits_slot;
static zval *ptest_epoch_slot;
/*
 * Late sides: (test number, key) pairs, each once, in static memory like the states below (php's memory use must not
 * change with them). An open-addressing set with linear probing; late() takes them out by scanning it. Above
 * PTEST_LATE_MAX sides, new ones are not kept: dropping can only lose sides, never invent them.
 */
#define PTEST_LATE_MAX 16384
#define PTEST_LATE_BITS 15
#define PTEST_LATE_SLOTS ((size_t) 1 << PTEST_LATE_BITS)
/* The sides late() returns at most at once: its string stays within 4 KiB. */
#define PTEST_LATE_PIECE 341

typedef struct {
	/* The test number; 0 for an empty slot (a decision started outside the tests belongs to no test). */
	uint64_t epoch;
	uint32_t key;
} ptest_late_side;

static ptest_late_side ptest_late[PTEST_LATE_SLOTS];
static size_t ptest_late_count;
/* Where late() goes on scanning. */
static size_t ptest_late_next;

static void ptest_late_clear(void)
{
	if (ptest_late_count) {
		memset(ptest_late, 0, sizeof(ptest_late));
		ptest_late_count = 0;
	}
	ptest_late_next = 0;
}

static zend_long ptest_epoch(void)
{
	zval *epoch = ptest_epoch_slot;

	if (!epoch) {
		return 0;
	}
	ZVAL_DEREF(epoch);
	return Z_TYPE_P(epoch) == IS_LONG ? Z_LVAL_P(epoch) : 0;
}

/* Writes "1" at `key` of the store; the store is a copy only when php has separated it (it is not mapped). */
static void ptest_hit(zend_long key)
{
	zval *slot = ptest_hits_slot;
	zend_string *hits;

	if (!slot) {
		return;
	}
	ZVAL_DEREF(slot);
	if (Z_TYPE_P(slot) != IS_STRING || key < 0 || (size_t) key >= Z_STRLEN_P(slot)) {
		return;
	}
	hits = Z_STR_P(slot);
	if (ZSTR_VAL(hits)[key] == '1') {
		return;
	}
	if (hits != ptest_shared_hits && (ZSTR_IS_INTERNED(hits) || GC_REFCOUNT(hits) > 1)) {
		zend_string *own = zend_string_init(ZSTR_VAL(hits), ZSTR_LEN(hits), 0);

		zend_string_release(hits);
		ZVAL_STR(slot, own);
		hits = own;
	}
	ZSTR_VAL(hits)[key] = '1';
	zend_string_forget_hash_val(hits);
}

/* Records `key` for the test numbered `epoch`. */
static void ptest_hit_for(zend_long key, zend_long epoch)
{
	uint64_t mixed;
	size_t at;

	if (PTEST_ELSEWHERE()) {
		return;
	}
	if (epoch == ptest_epoch()) {
		ptest_hit(key);
		return;
	}
	if (epoch <= 0 || key < 0 || key >= ptest_records || (zend_ulong) key > UINT32_MAX) {
		return;
	}
	mixed = (uint64_t) epoch * UINT64_C(0x9E3779B97F4A7C15) ^ (uint64_t) key;
	at = (size_t) ((mixed * UINT64_C(0x9E3779B97F4A7C15)) >> (64 - PTEST_LATE_BITS));
	while (ptest_late[at].epoch) {
		if (ptest_late[at].epoch == (uint64_t) epoch && ptest_late[at].key == (uint32_t) key) {
			return;
		}
		at = (at + 1) & (PTEST_LATE_SLOTS - 1);
	}
	if (ptest_late_count >= PTEST_LATE_MAX) {
		return;
	}
	ptest_late[at].epoch = (uint64_t) epoch;
	ptest_late[at].key = (uint32_t) key;
	ptest_late_count++;
}

/*
 * The state of the decisions in progress (loops, try statements, switch, match, ??=), by the caller's frame and the
 * key of the state. The table is static memory, not php's: every decision starts and ends a state, and php's memory
 * use must not change with them (docs/spec/coverage.md, 通過記録). It is an open-addressing table with linear probing
 * and backward-shift deletion (no tombstones, as every switch, match and ??= inserts and deletes an entry). A state's
 * value is twice the test number that started it, and 1 once entered.
 *
 * At PTEST_STATES_MAX states, the table is emptied: states left by statements that never finished (an exception thrown
 * out of a loop, a return from inside one) must not fill it. Emptying can only lose sides, never invent them.
 */
#define PTEST_STATES_MAX 4096
#define PTEST_STATE_BITS 13
#define PTEST_STATE_SLOTS ((size_t) 1 << PTEST_STATE_BITS)

typedef struct {
	/* The caller's frame; NULL for an empty slot. */
	const zend_execute_data *frame;
	zend_long key;
	zend_long value;
} ptest_state;

static ptest_state ptest_states[PTEST_STATE_SLOTS];
static size_t ptest_states_count;

/* The slot where the state (`frame`, `key`) is looked for first. */
static size_t ptest_state_home(const zend_execute_data *frame, zend_long key)
{
	uint64_t mixed = ((uint64_t) (uintptr_t) frame >> 4) ^ ((uint64_t) key * UINT64_C(0x9E3779B97F4A7C15));

	return (size_t) ((mixed * UINT64_C(0x9E3779B97F4A7C15)) >> (64 - PTEST_STATE_BITS));
}

/* The slot of the state (`frame`, `key`), or the empty slot where it would go. */
static ptest_state *ptest_state_slot(const zend_execute_data *frame, zend_long key)
{
	size_t at = ptest_state_home(frame, key);

	while (ptest_states[at].frame && (ptest_states[at].frame != frame || ptest_states[at].key != key)) {
		at = (at + 1) & (PTEST_STATE_SLOTS - 1);
	}
	return &ptest_states[at];
}

static void ptest_states_clear(void)
{
	if (ptest_states_count) {
		memset(ptest_states, 0, sizeof(ptest_states));
		ptest_states_count = 0;
	}
}

/* Starts the state `key` in the caller's frame: "not entered" for test `epoch`. */
static void ptest_state_begin(zend_execute_data *execute_data, zend_long key, zend_long epoch)
{
	const zend_execute_data *frame = EX(prev_execute_data);
	ptest_state *slot;

	if (PTEST_ELSEWHERE()) {
		return;
	}
	slot = ptest_state_slot(frame, key);
	if (!slot->frame) {
		if (ptest_states_count >= PTEST_STATES_MAX) {
			ptest_states_clear();
			slot = ptest_state_slot(frame, key);
		}
		slot->frame = frame;
		slot->key = key;
		ptest_states_count++;
	}
	slot->value = (zend_long) ((zend_ulong) epoch << 1);
}

/* The value of the state `key` in the caller's frame, or NULL; valid until a state is started or forgotten. */
static zend_long *ptest_state_find(zend_execute_data *execute_data, zend_long key)
{
	ptest_state *slot;

	if (PTEST_ELSEWHERE() || !ptest_states_count) {
		return NULL;
	}
	slot = ptest_state_slot(EX(prev_execute_data), key);
	return slot->frame ? &slot->value : NULL;
}

/* Forgets the state `key` in the caller's frame, moving back the states after it that probed past its slot. */
static void ptest_state_end(zend_execute_data *execute_data, zend_long key)
{
	ptest_state *slot;
	size_t hole;
	size_t at;

	if (PTEST_ELSEWHERE() || !ptest_states_count) {
		return;
	}
	slot = ptest_state_slot(EX(prev_execute_data), key);
	if (!slot->frame) {
		return;
	}
	hole = (size_t) (slot - ptest_states);
	at = hole;
	for (;;) {
		size_t home;

		at = (at + 1) & (PTEST_STATE_SLOTS - 1);
		if (!ptest_states[at].frame) {
			break;
		}
		home = ptest_state_home(ptest_states[at].frame, ptest_states[at].key);
		/* The state at `at` may move to the hole when its home is not in the cyclic range (hole, at]. */
		if (((at - home) & (PTEST_STATE_SLOTS - 1)) >= ((at - hole) & (PTEST_STATE_SLOTS - 1))) {
			ptest_states[hole] = ptest_states[at];
			hole = at;
		}
	}
	ptest_states[hole].frame = NULL;
	ptest_states_count--;
}

/*
 * Records `key` for the test that started the state `state` in the caller's frame. Without the state (the table was
 * emptied since, perhaps while a generator was suspended in a later test) it records nothing: the test running now
 * may not be the one that started the decision.
 */
static void ptest_hit_in(zend_execute_data *execute_data, zend_long state, zend_long key)
{
	zend_long *value = ptest_state_find(execute_data, state);

	if (value) {
		ptest_hit_for(key, (zend_long) ((zend_ulong) *value >> 1));
	}
}

/* The key of the second side of a branch recorded at `key`: -1, which records nothing, when there is none. */
static zend_long ptest_next_key(zend_long key)
{
	return key >= 0 && key < ZEND_LONG_MAX ? key + 1 : -1;
}

/* A value seen as php sees it in a condition, without the warning php gives for NAN. */
static bool ptest_truthy(zval *value)
{
	ZVAL_DEREF(value);
	if (Z_TYPE_P(value) == IS_DOUBLE) {
		return Z_DVAL_P(value) != 0.0 || zend_isnan(Z_DVAL_P(value));
	}
	return zend_is_true(value);
}

ZEND_BEGIN_ARG_WITH_RETURN_TYPE_INFO_EX(arginfo_ptest_b, 0, 3, IS_MIXED, 0)
	ZEND_ARG_TYPE_INFO(0, key, IS_LONG, 0)
	ZEND_ARG_TYPE_INFO(0, epoch, IS_LONG, 0)
	ZEND_ARG_TYPE_INFO(0, value, IS_MIXED, 0)
ZEND_END_ARG_INFO()

/* A condition: records `key` when `value` is true, `key + 1` when it is false, and returns it. */
static ZEND_METHOD(Ptest_Internal_Coverage, b)
{
	zend_long key;
	zend_long epoch;
	zval *value;

	ZEND_PARSE_PARAMETERS_START(3, 3)
		Z_PARAM_LONG(key)
		Z_PARAM_LONG(epoch)
		Z_PARAM_ZVAL(value)
	ZEND_PARSE_PARAMETERS_END();
	ptest_hit_for(ptest_truthy(value) ? key : ptest_next_key(key), epoch);
	RETURN_COPY_DEREF(value);
}

/* The left side of ??, evaluated by php as `left ?? null`: records `key` when not null, `key + 1` when null. */
static ZEND_METHOD(Ptest_Internal_Coverage, c)
{
	zend_long key;
	zend_long epoch;
	zval *value;

	ZEND_PARSE_PARAMETERS_START(3, 3)
		Z_PARAM_LONG(key)
		Z_PARAM_LONG(epoch)
		Z_PARAM_ZVAL(value)
	ZEND_PARSE_PARAMETERS_END();
	ZVAL_DEREF(value);
	ptest_hit_for(Z_TYPE_P(value) == IS_NULL ? ptest_next_key(key) : key, epoch);
	RETURN_COPY(value);
}

ZEND_BEGIN_ARG_WITH_RETURN_TYPE_INFO_EX(arginfo_ptest_r, 0, 1, IS_NULL, 0)
	ZEND_ARG_TYPE_INFO(0, key, IS_LONG, 0)
ZEND_END_ARG_INFO()

/*
 * The start of the right side of ??=, which php evaluates only when the left side is null (and of ?? and ?: whose left
 * side may suspend the generator): records `key + 1` for the test that started the decision (s()) before the right
 * side runs, so that the side stays when the right side throws, and tells q() so. The right side follows `r(K) ?? `.
 */
static ZEND_METHOD(Ptest_Internal_Coverage, r)
{
	zend_long key;
	zend_long *state;

	ZEND_PARSE_PARAMETERS_START(1, 1)
		Z_PARAM_LONG(key)
	ZEND_PARSE_PARAMETERS_END();
	state = ptest_state_find(execute_data, key);
	/* Without the state (the table was emptied), nothing is recorded, as in ptest_hit_in(). */
	if (!state) {
		RETURN_NULL();
	}
	if (!(*state & 1)) {
		ptest_hit_for(ptest_next_key(key), (zend_long) ((zend_ulong) *state >> 1));
		*state |= 1;
	}
	RETURN_NULL();
}

ZEND_BEGIN_ARG_WITH_RETURN_TYPE_INFO_EX(arginfo_ptest_q, 0, 3, IS_MIXED, 0)
	ZEND_ARG_TYPE_INFO(0, key, IS_LONG, 0)
	ZEND_ARG_TYPE_INFO(0, started, IS_NULL, 0)
	ZEND_ARG_TYPE_INFO(0, value, IS_MIXED, 0)
ZEND_END_ARG_INFO()

/*
 * The end of a ??= (and of ?? and ?: whose left side may suspend the generator), called after the value is known, as
 * q(K, null, null) in `s(K) ?? [EXPR, q(K, null, null)][0]`: records `key` for the test that started it (s()) when its
 * right side did not run (no r()), forgets the state, and returns the value. Without the state (the table was emptied)
 * it records nothing. No call is left pending while the generator is suspended, and the value stays the operator's, not
 * a call's: php does not pass it by reference either way.
 */
static ZEND_METHOD(Ptest_Internal_Coverage, q)
{
	zend_long key;
	zval *started;
	zval *value;
	zend_long *state;

	ZEND_PARSE_PARAMETERS_START(3, 3)
		Z_PARAM_LONG(key)
		Z_PARAM_ZVAL(started)
		Z_PARAM_ZVAL(value)
	ZEND_PARSE_PARAMETERS_END();
	(void) started;
	state = ptest_state_find(execute_data, key);
	if (state) {
		if (!(*state & 1)) {
			ptest_hit_for(key, (zend_long) ((zend_ulong) *state >> 1));
		}
		ptest_state_end(execute_data, key);
	}
	RETURN_COPY_DEREF(value);
}

ZEND_BEGIN_ARG_WITH_RETURN_TYPE_INFO_EX(arginfo_ptest_s, 0, 1, IS_MIXED, 0)
	ZEND_ARG_TYPE_INFO(0, state, IS_LONG, 0)
	ZEND_ARG_TYPE_INFO_WITH_DEFAULT_VALUE(0, epoch, IS_LONG, 1, "null")
	ZEND_ARG_TYPE_INFO_WITH_DEFAULT_VALUE(0, value, IS_MIXED, 0, "null")
ZEND_END_ARG_INFO()

/*
 * The start of a decision that later records find by `state` (the subject of a switch or match, the left side of ??=):
 * the caller passes the test number it read before evaluating `value`. Returns `value`.
 *
 * Where the value may suspend the generator, it is called alone before the value, as a statement or as `s(S) ?? VALUE`:
 * php would keep a call left pending in the suspended generator, and every value a form adds is a slot in the
 * generator's frame. The test number is then the current one (without `epoch`).
 */
static ZEND_METHOD(Ptest_Internal_Coverage, s)
{
	zend_long state;
	zend_long epoch = 0;
	bool current = true;
	zval *value = NULL;

	ZEND_PARSE_PARAMETERS_START(1, 3)
		Z_PARAM_LONG(state)
		Z_PARAM_OPTIONAL
		Z_PARAM_LONG_OR_NULL(epoch, current)
		Z_PARAM_ZVAL(value)
	ZEND_PARSE_PARAMETERS_END();
	/* Outside the first thread, the test number is not read either: it is the first thread's. */
	if (!PTEST_ELSEWHERE()) {
		ptest_state_begin(execute_data, state, current ? ptest_epoch() : epoch);
	}
	if (value) {
		RETURN_COPY_DEREF(value);
	}
	RETURN_NULL();
}

ZEND_BEGIN_ARG_WITH_RETURN_TYPE_INFO_EX(arginfo_ptest_h, 0, 2, IS_NULL, 0)
	ZEND_ARG_TYPE_INFO(0, state, IS_LONG, 0)
	ZEND_ARG_TYPE_INFO(0, key, IS_LONG, 0)
	ZEND_ARG_TYPE_INFO_WITH_DEFAULT_VALUE(0, finish, _IS_BOOL, 0, "false")
ZEND_END_ARG_INFO()

/*
 * A side of a switch or match that s() started as `state`: records `key` for the test that started it, and forgets the
 * state when `finish` (the case or arm was chosen). A case head calls it as a statement; in an expression, the value
 * follows `h(S, K) ?? `. A `key` of -1 records nothing: `h(S, -1, true)` only forgets the state.
 */
static ZEND_METHOD(Ptest_Internal_Coverage, h)
{
	zend_long state;
	zend_long key;
	bool finish = false;

	ZEND_PARSE_PARAMETERS_START(2, 3)
		Z_PARAM_LONG(state)
		Z_PARAM_LONG(key)
		Z_PARAM_OPTIONAL
		Z_PARAM_BOOL(finish)
	ZEND_PARSE_PARAMETERS_END();
	ptest_hit_in(execute_data, state, key);
	if (finish) {
		ptest_state_end(execute_data, state);
	}
	RETURN_NULL();
}

ZEND_BEGIN_ARG_WITH_RETURN_TYPE_INFO_EX(arginfo_ptest_v, 0, 2, _IS_BOOL, 0)
	ZEND_ARG_TYPE_INFO(0, state, IS_LONG, 0)
	ZEND_ARG_TYPE_INFO(0, truthy, _IS_BOOL, 0)
ZEND_END_ARG_INFO()

/*
 * The side of a condition that may suspend the generator, once known: in an expression, written
 * `(s(K) ?? COND) ? v(K, true) : v(K, false)`; for the condition of a statement, a statement at the start of the body
 * that runs when it is true and one where execution goes when it is false. Records `state` when `truthy`, `state + 1`
 * otherwise, for the test that started it, forgets the state, and returns `truthy`. Without
 * the state (the table was emptied while the generator was suspended) it records nothing, as q() does: the test that
 * resumed it must not get the side.
 */
static ZEND_METHOD(Ptest_Internal_Coverage, v)
{
	zend_long state;
	bool truthy;
	zend_long *value;

	ZEND_PARSE_PARAMETERS_START(2, 2)
		Z_PARAM_LONG(state)
		Z_PARAM_BOOL(truthy)
	ZEND_PARSE_PARAMETERS_END();
	value = ptest_state_find(execute_data, state);
	if (value) {
		ptest_hit_for(truthy ? state : ptest_next_key(state), (zend_long) ((zend_ulong) *value >> 1));
		ptest_state_end(execute_data, state);
	}
	RETURN_BOOL(truthy);
}

ZEND_BEGIN_ARG_WITH_RETURN_TYPE_INFO_EX(arginfo_ptest_z, 0, 2, IS_DOUBLE, 0)
	ZEND_ARG_TYPE_INFO(0, state, IS_LONG, 0)
	ZEND_ARG_TYPE_INFO(0, key, IS_LONG, 0)
ZEND_END_ARG_INFO()

/*
 * The condition of the arm added last to a match: php compares it only when no arm matched. Records `key` as h() does,
 * forgets the state, and returns NAN, which is identical to no value, so the arm never matches and the match goes on as
 * without it.
 */
static ZEND_METHOD(Ptest_Internal_Coverage, z)
{
	zend_long state;
	zend_long key;

	ZEND_PARSE_PARAMETERS_START(2, 2)
		Z_PARAM_LONG(state)
		Z_PARAM_LONG(key)
	ZEND_PARSE_PARAMETERS_END();
	ptest_hit_in(execute_data, state, key);
	ptest_state_end(execute_data, state);
	RETURN_DOUBLE(ZEND_NAN);
}

ZEND_BEGIN_ARG_WITH_RETURN_TYPE_INFO_EX(arginfo_ptest_fb, 0, 2, IS_VOID, 0)
	ZEND_ARG_TYPE_INFO(0, state, IS_LONG, 0)
	ZEND_ARG_TYPE_INFO(0, epoch, IS_LONG, 0)
ZEND_END_ARG_INFO()

/* The start of a loop or a try statement: its state, in the caller's frame, is "not entered" for test `epoch`. */
static ZEND_METHOD(Ptest_Internal_Coverage, fb)
{
	zend_long state;
	zend_long epoch;

	(void) return_value;
	ZEND_PARSE_PARAMETERS_START(2, 2)
		Z_PARAM_LONG(state)
		Z_PARAM_LONG(epoch)
	ZEND_PARSE_PARAMETERS_END();
	ptest_state_begin(execute_data, state, epoch);
}

ZEND_BEGIN_ARG_WITH_RETURN_TYPE_INFO_EX(arginfo_ptest_fe, 0, 2, IS_VOID, 0)
	ZEND_ARG_TYPE_INFO(0, state, IS_LONG, 0)
	ZEND_ARG_TYPE_INFO(0, key, IS_LONG, 0)
ZEND_END_ARG_INFO()

/* The body of a loop or a catch was entered: records `key` for the test that started the statement. */
static ZEND_METHOD(Ptest_Internal_Coverage, fe)
{
	zend_long state;
	zend_long key;
	zend_long *value;

	(void) return_value;
	ZEND_PARSE_PARAMETERS_START(2, 2)
		Z_PARAM_LONG(state)
		Z_PARAM_LONG(key)
	ZEND_PARSE_PARAMETERS_END();
	value = ptest_state_find(execute_data, state);
	/* Without the state (the table was emptied), nothing is recorded, as in ptest_hit_in(). */
	if (!value) {
		return;
	}
	if (!(*value & 1)) {
		ptest_hit_for(key, (zend_long) ((zend_ulong) *value >> 1));
		*value |= 1;
	}
}

/* After a loop, or at the start of a finally: records `key` if the statement's state is still "not entered". */
static ZEND_METHOD(Ptest_Internal_Coverage, fa)
{
	zend_long state;
	zend_long key;
	zend_long *value;

	(void) return_value;
	ZEND_PARSE_PARAMETERS_START(2, 2)
		Z_PARAM_LONG(state)
		Z_PARAM_LONG(key)
	ZEND_PARSE_PARAMETERS_END();
	value = ptest_state_find(execute_data, state);
	if (!value) {
		return;
	}
	if (!(*value & 1)) {
		ptest_hit_for(key, (zend_long) ((zend_ulong) *value >> 1));
	}
	ptest_state_end(execute_data, state);
}

ZEND_BEGIN_ARG_WITH_RETURN_TYPE_INFO_EX(arginfo_ptest_late, 0, 0, IS_STRING, 0)
ZEND_END_ARG_INFO()

/*
 * Takes out up to PTEST_LATE_PIECE of the late sides kept since they were last taken out, as PTEST_LATE_SIZE bytes
 * each; "" when none is left. The caller calls it until "", so that the memory it uses stays within one piece
 * whatever the number of sides. A side kept while they are taken out is taken out in this round or the next.
 */
static ZEND_METHOD(Ptest_Internal_Coverage, late)
{
	zend_string *piece;
	size_t wanted;
	size_t taken = 0;
	size_t scanned = 0;

	ZEND_PARSE_PARAMETERS_NONE();
	if (PTEST_ELSEWHERE()) {
		RETURN_EMPTY_STRING();
	}
	if (!ptest_late_count) {
		ptest_late_next = 0;
		RETURN_EMPTY_STRING();
	}
	wanted = ptest_late_count < PTEST_LATE_PIECE ? ptest_late_count : PTEST_LATE_PIECE;
	piece = zend_string_alloc(wanted * PTEST_LATE_SIZE, 0);
	while (taken < wanted && scanned < 2 * PTEST_LATE_SLOTS) {
		ptest_late_side *side = &ptest_late[ptest_late_next];

		if (side->epoch) {
			unsigned char *to = (unsigned char *) ZSTR_VAL(piece) + taken * PTEST_LATE_SIZE;

			for (int byte = 0; byte < 8; byte++) {
				to[byte] = (unsigned char) (side->epoch >> (8 * byte));
			}
			for (int byte = 0; byte < 4; byte++) {
				to[8 + byte] = (unsigned char) (side->key >> (8 * byte));
			}
			side->epoch = 0;
			ptest_late_count--;
			taken++;
		}
		ptest_late_next = (ptest_late_next + 1) & (PTEST_LATE_SLOTS - 1);
		scanned++;
	}
	if (!ptest_late_count) {
		ptest_late_next = 0;
	}
	ZSTR_LEN(piece) = taken * PTEST_LATE_SIZE;
	ZSTR_VAL(piece)[ZSTR_LEN(piece)] = '\0';
	RETURN_NEW_STR(piece);
}

static void ptest_branches_shutdown(void)
{
	ptest_late_clear();
	ptest_states_clear();
	ptest_hits_slot = NULL;
	ptest_epoch_slot = NULL;
}

/* Ptest\Internal\Coverage::absorb(): adds the operators and runs another process wrote out to this process's records. */
ZEND_BEGIN_ARG_WITH_RETURN_TYPE_INFO_EX(arginfo_ptest_absorb, 0, 2, IS_VOID, 0)
	ZEND_ARG_TYPE_INFO(0, operators, IS_ARRAY, 0)
	ZEND_ARG_TYPE_INFO(0, executed, IS_LONG, 0)
ZEND_END_ARG_INFO()

static ZEND_METHOD(Ptest_Internal_Coverage, absorb)
{
	HashTable *operators;
	zend_long executed;
	zval *mutant;

	(void) return_value;
	ZEND_PARSE_PARAMETERS_START(2, 2)
		Z_PARAM_ARRAY_HT(operators)
		Z_PARAM_LONG(executed)
	ZEND_PARSE_PARAMETERS_END();
	if (PTEST_ELSEWHERE()) {
		return;
	}
	if (ptest_recording) {
		ZEND_HASH_FOREACH_VAL(operators, mutant) {
			if (Z_TYPE_P(mutant) == IS_LONG) {
				ptest_record(Z_LVAL_P(mutant));
			}
		} ZEND_HASH_FOREACH_END();
	}
	if (executed > 0 && ptest_executed <= ZEND_LONG_MAX - executed) {
		ptest_executed += executed;
	}
}

static const zend_function_entry ptest_coverage_methods[] = {
	ZEND_ME(Ptest_Internal_Coverage, absorb, arginfo_ptest_absorb, ZEND_ACC_PUBLIC | ZEND_ACC_STATIC)
	ZEND_ME(Ptest_Internal_Coverage, b, arginfo_ptest_b, ZEND_ACC_PUBLIC | ZEND_ACC_STATIC)
	ZEND_ME(Ptest_Internal_Coverage, c, arginfo_ptest_b, ZEND_ACC_PUBLIC | ZEND_ACC_STATIC)
	ZEND_ME(Ptest_Internal_Coverage, executed, arginfo_ptest_executed, ZEND_ACC_PUBLIC | ZEND_ACC_STATIC)
	ZEND_ME(Ptest_Internal_Coverage, fa, arginfo_ptest_fe, ZEND_ACC_PUBLIC | ZEND_ACC_STATIC)
	ZEND_ME(Ptest_Internal_Coverage, fb, arginfo_ptest_fb, ZEND_ACC_PUBLIC | ZEND_ACC_STATIC)
	ZEND_ME(Ptest_Internal_Coverage, fe, arginfo_ptest_fe, ZEND_ACC_PUBLIC | ZEND_ACC_STATIC)
	ZEND_ME(Ptest_Internal_Coverage, h, arginfo_ptest_h, ZEND_ACC_PUBLIC | ZEND_ACC_STATIC)
	ZEND_ME(Ptest_Internal_Coverage, k, arginfo_ptest_k, ZEND_ACC_PUBLIC | ZEND_ACC_STATIC)
	ZEND_ME(Ptest_Internal_Coverage, late, arginfo_ptest_late, ZEND_ACC_PUBLIC | ZEND_ACC_STATIC)
	ZEND_ME(Ptest_Internal_Coverage, m, arginfo_ptest_m, ZEND_ACC_PUBLIC | ZEND_ACC_STATIC)
	ZEND_ME(Ptest_Internal_Coverage, mutant, arginfo_ptest_mutant, ZEND_ACC_PUBLIC | ZEND_ACC_STATIC)
	ZEND_ME(Ptest_Internal_Coverage, operators, arginfo_ptest_operators, ZEND_ACC_PUBLIC | ZEND_ACC_STATIC)
	ZEND_ME(Ptest_Internal_Coverage, q, arginfo_ptest_q, ZEND_ACC_PUBLIC | ZEND_ACC_STATIC)
	ZEND_ME(Ptest_Internal_Coverage, r, arginfo_ptest_r, ZEND_ACC_PUBLIC | ZEND_ACC_STATIC)
	ZEND_ME(Ptest_Internal_Coverage, s, arginfo_ptest_s, ZEND_ACC_PUBLIC | ZEND_ACC_STATIC)
	ZEND_ME(Ptest_Internal_Coverage, record, arginfo_ptest_record, ZEND_ACC_PUBLIC | ZEND_ACC_STATIC)
	ZEND_ME(Ptest_Internal_Coverage, status, arginfo_ptest_status, ZEND_ACC_PUBLIC | ZEND_ACC_STATIC)
	ZEND_ME(Ptest_Internal_Coverage, v, arginfo_ptest_v, ZEND_ACC_PUBLIC | ZEND_ACC_STATIC)
	ZEND_ME(Ptest_Internal_Coverage, z, arginfo_ptest_z, ZEND_ACC_PUBLIC | ZEND_ACC_STATIC)
	ZEND_FE_END
};

static void ptest_register_coverage_class(void)
{
	zend_class_entry ce;

	INIT_NS_CLASS_ENTRY(ce, "Ptest\\Internal", "Coverage", ptest_coverage_methods);
	ptest_coverage_ce = zend_register_internal_class(&ce);
	ptest_coverage_ce->ce_flags |= ZEND_ACC_FINAL;
	zend_declare_property_string(ptest_coverage_ce, "hits", sizeof("hits") - 1, "", ZEND_ACC_PUBLIC | ZEND_ACC_STATIC);
	/* The number of the test running, which ptest's PHP library sets (see ptest_hit_for()). */
	zend_declare_property_long(ptest_coverage_ce, "t", sizeof("t") - 1, 0, ZEND_ACC_PUBLIC | ZEND_ACC_STATIC);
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

/*
 * Another process (docs/spec/processes.md, docs/spec/extension.md 別のプロセスでの動き): a php that a test started or
 * called, given ptest.share, the directory where ptest puts the map for that process while an instrumented run goes
 * on. Without the map the extension does nothing at all.
 *
 * The map there is the map of ptest.map preceded by three fields, each ended by a NUL byte: PTEST_SHARE_MAGIC, the
 * length of the record store, and 1 for a map of ptest mutate (0 otherwise). Its identifier is the XXH64 of the
 * whole file, which every record written out carries, so that ptest finds a process that ran another map.
 *
 * In this file "server" means a php that serves requests one after another: php -S, whose processes are started by
 * PHP_CLI_SERVER_WORKERS, and php-fpm, whose master runs the startup and starts and ends its processes as the pool says.
 *
 * The value of the test (ptest.tag for a process, the X-Ptest header for a request to a server) is the ID ptest's PHP
 * library issued, optionally followed by ",<mutant>,<limit in seconds>". In the header of a request of ptest mutate, the
 * ID is followed by "-<token>": any HTTP client can send the header, so under a map of ptest mutate a server takes no
 * value without the token of the run. The token is joined to the ID, and not a field of its own, for the extension of
 * 0.2.1 to still write out a record, which tells ptest that the extension must be replaced: it drops a value with a field
 * it does not know. The files of ptest.share may themselves be served to any client, when the document root covers the
 * project: ptest writes there not the token but its SHA-256, in the file "token.sha256", before the map of ptest
 * mutate. A process or request with an ID writes out its records when it ends, as `<id>.<pid>.<n>.out` in ptest.share,
 * written under another name and renamed, so that ptest never reads half of one:
 *   ptest-out-1\n id <id>\n map <identifier>\n version <PHP_PTEST_VERSION>\n sapi <the name of the SAPI>\n
 *   workers <processes of the server, or 0>\n
 *   pool <static, dynamic or ondemand>\n active <the most processes of the pool ever busy at once>\n
 *     (both only from php-fpm, when fpm_get_status() tells them)
 *   operators <the mutants whose operator ran, by commas>\n executed <runs of the active mutant's operator>\n
 *   keys <count>\n and then the keys of the records, 4 bytes each, little-endian.
 * When that fails, it leaves an empty file `<id>.<pid>.<n>.unwritten` in place of the records, for ptest to name the
 * cause: php's log may go nowhere. A full tmpfs still takes an empty file.
 */
#define PTEST_SHARE_MAGIC "ptest-share-map-1"
#define PTEST_SHARE_HEADER 3
#define PTEST_ID_MAX 96
/* A SHA-256 in lowercase hexadecimal digits. */
#define PTEST_DIGEST_LENGTH 64

/*
 * ptest.share as it was when php started, NULL when it was not given. Set before any request and only read after that,
 * by every thread. The setting itself is not read again: the pool of php-fpm can give its processes another value.
 */
static char *ptest_share_directory;
/* Whether this process runs the map of ptest.share. */
static bool ptest_share_active;
static XXH64_hash_t ptest_share_identifier;
static bool ptest_share_mutate;
/* The digest of the token of the run that wrote the map, empty for a map that is not of ptest mutate and in a cli process. */
static char ptest_share_digest[PTEST_DIGEST_LENGTH + 1];
/* The ID of the process or request, empty without one. */
static char ptest_tag_id[PTEST_ID_MAX + 1];
static zend_long ptest_tag_mutant;
static zend_long ptest_tag_limit;
/* How many records this process wrote out, for their names. */
static unsigned long ptest_out_count;
/* The processes of the server: as started for php -S, at the start of the request for php-fpm (0 for a process). */
static zend_long ptest_server_workers;
/* Of the php-fpm pool at the start of the request: its type ("pm"), empty when it cannot be read, and the most
 * processes ever busy at once, -1 when it cannot be read. */
static char ptest_pool_type[16];
static zend_long ptest_pool_active = -1;
/* Whether this is a server given ptest.share, which reads the map again at the start of every request. */
static bool ptest_server;
/* The map as last seen (by stat), so that a request reads it again only when it changed. */
static struct stat ptest_server_seen;
static bool ptest_server_seen_any;

/* Reads the value of a test. Nothing is kept for anything that is not one. A token stays in the ID; it is not checked here. */
static void ptest_parse_tag(const char *value, size_t length)
{
	size_t id = 0;
	zend_long numbers[2] = {0, 0};
	int count = 0;

	ptest_tag_id[0] = '\0';
	ptest_tag_mutant = 0;
	ptest_tag_limit = 0;
	while (id < length && value[id] != ',') {
		char c = value[id];

		if (id == PTEST_ID_MAX || !((c >= '0' && c <= '9') || (c >= 'a' && c <= 'z') || (c >= 'A' && c <= 'Z') || c == '-')) {
			return;
		}
		id++;
	}
	if (id == 0) {
		return;
	}
	for (size_t i = id; i < length; i++) {
		if (value[i] == ',') {
			if (count == 2) {
				return;
			}
			count++;
			continue;
		}
		if (value[i] < '0' || value[i] > '9' || numbers[count - 1] > (ZEND_LONG_MAX - 9) / 10) {
			return;
		}
		numbers[count - 1] = numbers[count - 1] * 10 + (value[i] - '0');
	}
	if (count != 0 && count != 2) {
		return;
	}
	memcpy(ptest_tag_id, value, id);
	ptest_tag_id[id] = '\0';
	ptest_tag_mutant = numbers[0];
	ptest_tag_limit = numbers[1];
}

/* False when the digest cannot be read. */
static bool ptest_load_share_digest(const char *share)
{
	char path[PATH_MAX];
	size_t length;
	char *text;
	bool loaded;

	if ((size_t) snprintf(path, sizeof(path), "%s/token.sha256", share) >= sizeof(path)) {
		return false;
	}
	text = ptest_read_file(path, &length);
	loaded = text && length == PTEST_DIGEST_LENGTH;
	if (loaded) {
		memcpy(ptest_share_digest, text, length);
		ptest_share_digest[length] = '\0';
	}
	free(text);
	return loaded;
}

/* Whether the value of a request was issued by the run that wrote the map. Takes as long whatever the bytes are. */
static bool ptest_is_share_token(const char *token, size_t length)
{
	static const char digits[] = "0123456789abcdef";
	PHP_SHA256_CTX context;
	unsigned char digest[PTEST_DIGEST_LENGTH / 2];
	unsigned char different = 0;

	if (!ptest_share_digest[0]) {
		return false;
	}
	PHP_SHA256Init(&context);
	PHP_SHA256Update(&context, (const unsigned char *) token, length);
	PHP_SHA256Final(digest, &context);
	for (size_t i = 0; i < sizeof(digest); i++) {
		different |= (unsigned char) (digits[digest[i] >> 4] ^ ptest_share_digest[2 * i]);
		different |= (unsigned char) (digits[digest[i] & 15] ^ ptest_share_digest[2 * i + 1]);
	}
	return different == 0;
}

/*
 * Reads the map of ptest.share into ptest_map (initialised by the caller) and the length of the record store.
 * False when there is none or it is not one ptest wrote: the process then runs as if the extension were not there. Also
 * false in a server for a map of ptest mutate without its digest: no value could be checked.
 */
static bool ptest_load_share_map(const char *share)
{
	char path[PATH_MAX];
	size_t length;
	char *text;
	char *fields[PTEST_SHARE_HEADER];
	size_t start = 0;
	int count = 0;
	size_t records;
	bool loaded;

	ptest_share_digest[0] = '\0';
	if ((size_t) snprintf(path, sizeof(path), "%s/map", share) >= sizeof(path)) {
		return false;
	}
	text = ptest_read_file(path, &length);
	if (!text) {
		return false;
	}
	for (size_t i = 0; i < length && count < PTEST_SHARE_HEADER; i++) {
		if (text[i] == '\0') {
			fields[count++] = text + start;
			start = i + 1;
		}
	}
	loaded = count == PTEST_SHARE_HEADER && strcmp(fields[0], PTEST_SHARE_MAGIC) == 0
		&& ptest_parse_length(fields[1], &records) && records <= PTEST_MAX_RECORDS
		&& (strcmp(fields[2], "0") == 0 || strcmp(fields[2], "1") == 0)
		&& ptest_parse_entries(text, length, start, NULL);
	if (loaded) {
		ptest_records = (zend_long) records;
		ptest_share_mutate = fields[2][0] == '1';
		ptest_share_identifier = XXH64(text, length, 0);
		if (ptest_share_mutate && ptest_server) {
			loaded = ptest_load_share_digest(share);
		}
	}
	free(text);
	return loaded;
}

static bool ptest_append(char **buffer, size_t *length, size_t *capacity, const char *bytes, size_t size)
{
	if (*length + size > *capacity) {
		size_t larger = (*capacity ? *capacity : 4096);
		char *grown;

		while (larger < *length + size) {
			larger *= 2;
		}
		grown = realloc(*buffer, larger);
		if (!grown) {
			return false;
		}
		*buffer = grown;
		*capacity = larger;
	}
	memcpy(*buffer + *length, bytes, size);
	*length += size;
	return true;
}

/* Writes the whole buffer to fd, continuing after interruptions and short writes. */
static bool ptest_write_all(int fd, const char *bytes, size_t length)
{
	while (length > 0) {
		ssize_t written = write(fd, bytes, length);

		if (written < 0 && errno == EINTR) {
			continue;
		}
		if (written <= 0) {
			return false;
		}
		bytes += written;
		length -= (size_t) written;
	}
	return true;
}

/* Leaves the mark of records that could not be written (see above). Without it, ptest only finds the records missing. */
static void ptest_mark_unwritten(unsigned long number)
{
	char path[PATH_MAX];
	int fd;

	if ((size_t) snprintf(path, sizeof(path), "%s/%s.%ld.%lu.unwritten", ptest_share_directory, ptest_tag_id, (long) getpid(), number) >= sizeof(path)) {
		return;
	}
	fd = open(path, O_WRONLY | O_CREAT | O_EXCL | O_CLOEXEC, 0644);
	if (fd >= 0) {
		close(fd);
	}
}

/*
 * Writes out the records of the process or request with an ID (see above), even when it ran no line of the map, so that
 * ptest knows the records came back. A failure leaves only the mark of it.
 */
static void ptest_write_out(void)
{
	const char *share = ptest_share_directory;
	zval *slot = ptest_hits_slot;
	char line[256];
	char *buffer = NULL;
	size_t length = 0;
	size_t capacity = 0;
	size_t keys = 0;
	const char *hits = NULL;
	size_t records = 0;
	char temporary[PATH_MAX];
	char final[PATH_MAX];
	unsigned long number = ptest_out_count++;
	int fd;
	bool ok;

	if (!ptest_tag_id[0] || !share) {
		return;
	}
	if (slot) {
		ZVAL_DEREF(slot);
		if (Z_TYPE_P(slot) == IS_STRING) {
			hits = Z_STRVAL_P(slot);
			records = Z_STRLEN_P(slot);
			for (size_t i = 0; i < records; i++) {
				keys += hits[i] == '1';
			}
		}
	}
	ok = ptest_append(&buffer, &length, &capacity, "ptest-out-1\n", sizeof("ptest-out-1\n") - 1);
	snprintf(line, sizeof(line), "id %s\nmap %016llx\nversion %s\nsapi %s\nworkers " ZEND_LONG_FMT "\n",
		ptest_tag_id, (unsigned long long) ptest_share_identifier, PHP_PTEST_VERSION, sapi_module.name, ptest_server_workers);
	ok = ok && ptest_append(&buffer, &length, &capacity, line, strlen(line));
	if (ptest_pool_type[0] && ptest_pool_active >= 0) {
		snprintf(line, sizeof(line), "pool %s\nactive " ZEND_LONG_FMT "\n", ptest_pool_type, ptest_pool_active);
		ok = ok && ptest_append(&buffer, &length, &capacity, line, strlen(line));
	}
	ok = ok && ptest_append(&buffer, &length, &capacity, "operators ", sizeof("operators ") - 1);
	if (ptest_recording) {
		zend_ulong mutant;
		bool first = true;

		ZEND_HASH_FOREACH_NUM_KEY(&ptest_ran, mutant) {
			snprintf(line, sizeof(line), "%s" ZEND_ULONG_FMT, first ? "" : ",", mutant);
			ok = ok && ptest_append(&buffer, &length, &capacity, line, strlen(line));
			first = false;
		} ZEND_HASH_FOREACH_END();
	}
	if (ptest_browser_request) {
		snprintf(line, sizeof(line), "\nbrowser %s", ptest_browser_path ? ptest_reason_names[ptest_browser_reason] : "ok");
		ok = ok && ptest_append(&buffer, &length, &capacity, line, strlen(line));
	}
	snprintf(line, sizeof(line), "\nexecuted " ZEND_LONG_FMT "\nkeys %zu\n", ptest_executed, keys);
	ok = ok && ptest_append(&buffer, &length, &capacity, line, strlen(line));
	for (size_t i = 0; ok && i < records; i++) {
		if (hits[i] == '1') {
			unsigned char key[4] = {(unsigned char) i, (unsigned char) (i >> 8), (unsigned char) (i >> 16), (unsigned char) (i >> 24)};

			ok = ptest_append(&buffer, &length, &capacity, (const char *) key, sizeof(key));
		}
	}
	if (ptest_browser_request && ptest_browser_path) {
		ok = ok && ptest_append(&buffer, &length, &capacity, ptest_browser_path, strlen(ptest_browser_path));
	}
	if (!ok
		|| (size_t) snprintf(temporary, sizeof(temporary), "%s/.%s.%ld.%lu.tmp", share, ptest_tag_id, (long) getpid(), number) >= sizeof(temporary)
		|| (size_t) snprintf(final, sizeof(final), "%s/%s.%ld.%lu.out", share, ptest_tag_id, (long) getpid(), number) >= sizeof(final)) {
		free(buffer);
		ptest_mark_unwritten(number);
		return;
	}
	fd = open(temporary, O_WRONLY | O_CREAT | O_EXCL | O_CLOEXEC, 0644);
	if (fd < 0) {
		free(buffer);
		ptest_mark_unwritten(number);
		return;
	}
	/* ptest, maybe another user than the one of a container, reads and removes it. */
	ok = ptest_write_all(fd, buffer, length) && fchmod(fd, 0644) == 0;
	free(buffer);
	if (close(fd) != 0 || !ok || rename(temporary, final) != 0) {
		unlink(temporary);
		ptest_mark_unwritten(number);
	}
}


/* The class of the record store, as php keeps it in the class table, for a server to hide it while there is no map. */
#define PTEST_CLASS_KEY "ptest\\internal\\coverage"

/*
 * The names of the class's entry in the class table, kept for the life of the process: the one php gave it, and the
 * one it has while hidden. The hidden name begins with a NUL byte, which no class name has and which
 * get_declared_classes() leaves out. While hidden, the class also names no module, so that the list of the extension's
 * classes (ReflectionExtension::getClassNames()) leaves it out; the module is kept here.
 */
static zend_string *ptest_class_key;
static zend_string *ptest_class_hidden_key;
static zend_module_entry *ptest_class_module;

/*
 * A server hides the class of the record store from the requests while there is no map (docs/spec/extension.md,
 * テストから見える違い) and shows it again when the map comes. The entry is renamed in place, not taken out and put
 * back: when it was taken out and put back at the end of the table, the classes a request declared stayed into the
 * next request of the process, which then failed with "Cannot redeclare class". It is shown again at the end of every
 * request.
 */
static void ptest_class_visible(bool visible)
{
	HashTable *classes = CG(class_table);
	zend_string *from = visible ? ptest_class_hidden_key : ptest_class_key;
	zend_string *to = visible ? ptest_class_key : ptest_class_hidden_key;
	zval *entry;

	if (!from || !to) {
		return;
	}
	entry = zend_hash_find(classes, from);
	if (!entry) {
		return;
	}
	/* The value of a hash table's entry is the first member of its bucket. */
	zend_hash_set_bucket_key(classes, (Bucket *) entry, to);
	if (visible) {
		ptest_coverage_ce->info.internal.module = ptest_class_module;
	} else {
		ptest_class_module = ptest_coverage_ce->info.internal.module;
		ptest_coverage_ce->info.internal.module = NULL;
	}
}

/*
 * The two names of ptest_class_visible(), at the startup of a server. Not interned: the strings must stay valid and in
 * place for the life of the process, whatever OPcache does with the interned strings of the startup.
 */
static void ptest_class_keys(void)
{
	ptest_class_key = zend_string_init(PTEST_CLASS_KEY, sizeof(PTEST_CLASS_KEY) - 1, 1);
	ptest_class_hidden_key = zend_string_init("\0" PTEST_CLASS_KEY, sizeof(PTEST_CLASS_KEY), 1);
	zend_string_hash_val(ptest_class_key);
	zend_string_hash_val(ptest_class_hidden_key);
}

/* Removes the compiled code of every original of the map from OPcache, when OPcache is there. */
static void ptest_invalidate(HashTable *originals)
{
	zend_function *invalidate = zend_hash_str_find_ptr(CG(function_table), "opcache_invalidate", sizeof("opcache_invalidate") - 1);
	zend_string *original;

	if (!invalidate) {
		return;
	}
	ZEND_HASH_FOREACH_STR_KEY(originals, original) {
		zval arguments[2];
		zval result;

		ZVAL_STR_COPY(&arguments[0], original);
		ZVAL_TRUE(&arguments[1]);
		ZVAL_UNDEF(&result);
		zend_call_known_function(invalidate, NULL, NULL, &result, 2, arguments, NULL);
		zval_ptr_dtor(&arguments[0]);
		zval_ptr_dtor(&result);
	} ZEND_HASH_FOREACH_END();
}

/* The originals of the current map, in request memory, for ptest_invalidate(). */
static void ptest_add_originals(HashTable *originals)
{
	zend_string *original;

	ZEND_HASH_FOREACH_STR_KEY(&ptest_map, original) {
		zend_hash_add_empty_element(originals, original);
	} ZEND_HASH_FOREACH_END();
}

/*
 * What OPcache holds, shared by the processes of a server. OPcache is shared by them, so a process that served no request
 * while a map came and went must still know which files another process compiled with which instrumentation: the map
 * OPcache was last brought in line with (by stat), its identifier, and its originals (paths, each ending in NUL).
 * Allocated before the server starts its processes, so that they all see the same memory. Pages are taken as written.
 */
#define PTEST_SERVER_STATE_SIZE ((size_t) 64 << 20)

typedef struct {
	pthread_mutex_t lock;
	bool any;
	struct stat seen;
	bool active;
	XXH64_hash_t identifier;
	/* The originals did not fit (or a process died while writing them): they are not known. */
	bool unknown;
	size_t length;
	char originals[];
} ptest_server_state;

static ptest_server_state *ptest_server_shared;

static void ptest_server_share_state(void)
{
	pthread_mutexattr_t attributes;
	void *memory = mmap(NULL, PTEST_SERVER_STATE_SIZE, PROT_READ | PROT_WRITE, MAP_SHARED | MAP_ANONYMOUS | MAP_NORESERVE, -1, 0);

	if (memory == MAP_FAILED) {
		return;
	}
	ptest_server_shared = memory;
	pthread_mutexattr_init(&attributes);
	pthread_mutexattr_setpshared(&attributes, PTHREAD_PROCESS_SHARED);
	pthread_mutexattr_setrobust(&attributes, PTHREAD_MUTEX_ROBUST);
	pthread_mutex_init(&ptest_server_shared->lock, &attributes);
	pthread_mutexattr_destroy(&attributes);
}

/* Whether the map seen now (exists, now) is the one recorded as (any, seen). */
static bool ptest_same_map(bool exists, const struct stat *now, bool any, const struct stat *seen)
{
	if (!exists || !any) {
		return !exists && !any;
	}
	return now->st_dev == seen->st_dev && now->st_ino == seen->st_ino && now->st_size == seen->st_size
		&& now->st_mtim.tv_sec == seen->st_mtim.tv_sec && now->st_mtim.tv_nsec == seen->st_mtim.tv_nsec;
}

/* Calls opcache_reset() when OPcache is there: for originals that are not known. */
static void ptest_opcache_reset(void)
{
	zend_function *reset = zend_hash_str_find_ptr(CG(function_table), "opcache_reset", sizeof("opcache_reset") - 1);
	zval result;

	if (!reset) {
		return;
	}
	ZVAL_UNDEF(&result);
	zend_call_known_function(reset, NULL, NULL, &result, 0, NULL, NULL);
	zval_ptr_dtor(&result);
}

/* This process reads the map again (exists, now): only its own state changes. */
static void ptest_server_load(const char *share, bool exists, const struct stat *now)
{
	zend_hash_clean(&ptest_map);
	ptest_substituted = 0;
	memset(ptest_skipped, 0, sizeof(ptest_skipped));
	memset(ptest_first_skipped, 0, sizeof(ptest_first_skipped));
	ptest_share_active = exists && ptest_load_share_map(share);
	if (!ptest_share_active) {
		/* A map that cannot be read (not one ptest wrote, or without its digest) is read again at the next request. */
		zend_hash_clean(&ptest_map);
		ptest_server_seen_any = false;
		ptest_share_identifier = 0;
		return;
	}
	ptest_server_seen = *now;
	ptest_server_seen_any = true;
	if (ptest_share_mutate && !ptest_operators_installed) {
		/*
		 * Installed once and kept until the server ends: code compiled while they were installed calls them. Every
		 * file of the map is compiled again after the map changed (it is removed from OPcache).
		 */
		ptest_install_operators();
	}
}

/*
 * The map changed since OPcache was last brought in line with it (by this or another process): reads it, removes from
 * OPcache every file of the old and the new map, and records the new one as what OPcache holds.
 */
static void ptest_server_sync(const char *share, bool exists, const struct stat *now)
{
	ptest_server_state *state = ptest_server_shared;
	HashTable originals;
	size_t capacity = PTEST_SERVER_STATE_SIZE - offsetof(ptest_server_state, originals);
	bool unknown = state->unknown;
	zend_string *original;

	zend_hash_init(&originals, 64, NULL, NULL, 0);
	for (size_t at = 0; at < state->length; at += strlen(state->originals + at) + 1) {
		zend_hash_str_add_empty_element(&originals, state->originals + at, strlen(state->originals + at));
	}
	ptest_add_originals(&originals);
	ptest_server_load(share, exists, now);
	if (ptest_share_active) {
		ptest_add_originals(&originals);
	}
	if (state->active != ptest_share_active || state->identifier != ptest_share_identifier || unknown) {
		ptest_invalidate(&originals);
		if (unknown) {
			ptest_opcache_reset();
		}
	}
	zend_hash_destroy(&originals);
	state->any = ptest_server_seen_any;
	state->seen = *now;
	state->active = ptest_share_active;
	state->identifier = ptest_share_identifier;
	state->unknown = false;
	state->length = 0;
	ZEND_HASH_FOREACH_STR_KEY(&ptest_map, original) {
		if (ZSTR_LEN(original) + 1 > capacity - state->length) {
			state->unknown = true;
			state->length = 0;
			break;
		}
		memcpy(state->originals + state->length, ZSTR_VAL(original), ZSTR_LEN(original) + 1);
		state->length += ZSTR_LEN(original) + 1;
	} ZEND_HASH_FOREACH_END();
}

/*
 * At the start of a request of a server: reads the map again when it changed (or appeared or went away). When OPcache was
 * not yet brought in line with that change by any process, removes from OPcache every file of the old and the new map,
 * so that no compiled code of another instrumentation stays.
 */
/*
 * Takes the lock of the shared state. False when it cannot be taken: the state is then left alone. The lock is held
 * only by code that releases it also when php bails out (a fatal error, such as memory_limit), so that a living
 * process never keeps it.
 */
static bool ptest_server_lock(ptest_server_state *state)
{
	int locked = pthread_mutex_lock(&state->lock);

	if (locked == EOWNERDEAD) {
		/* A process died while it held the lock: what it was writing is not known, so OPcache is brought in line. */
		state->unknown = true;
		state->any = true;
		memset(&state->seen, 0, sizeof(state->seen));
		pthread_mutex_consistent(&state->lock);
		return true;
	}
	return locked == 0;
}

/* The map seen now at path: whether it exists, and its stat (zeroed when it does not). */
static bool ptest_stat_map(const char *path, struct stat *now)
{
	if (stat(path, now) == 0) {
		return true;
	}
	memset(now, 0, sizeof(*now));
	return false;
}

static void ptest_server_refresh(const char *share)
{
	ptest_server_state *state = ptest_server_shared;
	char path[PATH_MAX];

	if (!state || (size_t) snprintf(path, sizeof(path), "%s/map", share) >= sizeof(path)) {
		return;
	}
	if (!ptest_server_lock(state)) {
		/* Not known what OPcache holds: this process only reads the map again, as it is now. */
		struct stat now;
		bool exists = ptest_stat_map(path, &now);

		if (!ptest_same_map(exists, &now, ptest_server_seen_any, &ptest_server_seen)) {
			ptest_server_load(share, exists, &now);
		}
		return;
	}
	zend_try {
		/*
		 * Looked at under the lock: a map seen before it could be older than the one another process recorded while
		 * this one waited, and recording it would take the state back.
		 */
		struct stat now;
		bool exists = ptest_stat_map(path, &now);

		if (!ptest_same_map(exists, &now, state->any, &state->seen)) {
			ptest_server_sync(share, exists, &now);
		} else if (!ptest_same_map(exists, &now, ptest_server_seen_any, &ptest_server_seen)) {
			ptest_server_load(share, exists, &now);
			if (ptest_share_active != state->active || ptest_share_identifier != state->identifier) {
				/* The map was replaced between the stat and the read. */
				ptest_server_sync(share, exists, &now);
			}
		}
	} zend_catch {
		/* What this process was writing is not known: the next request of any process brings OPcache in line. */
		state->unknown = true;
		state->any = true;
		memset(&state->seen, 0, sizeof(state->seen));
		pthread_mutex_unlock(&state->lock);
		zend_bailout();
	} zend_end_try();
	pthread_mutex_unlock(&state->lock);
}

/*
 * At the end of a request of a server: when another process brought OPcache in line with another map while this request
 * ran, the files this request compiled with the map it started under are not what OPcache is recorded to hold. Removes
 * from OPcache every file of this request's map and of the recorded one, so that they are compiled again.
 */
static void ptest_server_settle(void)
{
	ptest_server_state *state = ptest_server_shared;

	if (!state || !ptest_server_lock(state)) {
		return;
	}
	zend_try {
		if (state->active != ptest_share_active || state->identifier != ptest_share_identifier) {
			HashTable originals;

			zend_hash_init(&originals, 64, NULL, NULL, 0);
			for (size_t at = 0; at < state->length; at += strlen(state->originals + at) + 1) {
				zend_hash_str_add_empty_element(&originals, state->originals + at, strlen(state->originals + at));
			}
			ptest_add_originals(&originals);
			ptest_invalidate(&originals);
			if (state->unknown) {
				ptest_opcache_reset();
			}
			zend_hash_destroy(&originals);
		}
	} zend_catch {
		/* As in ptest_server_refresh(): the next request brings OPcache in line. */
		state->unknown = true;
		state->any = true;
		memset(&state->seen, 0, sizeof(state->seen));
		pthread_mutex_unlock(&state->lock);
		zend_bailout();
	} zend_end_try();
	pthread_mutex_unlock(&state->lock);
}

/*
 * Another process (a server, and a process run with the cli SAPI) compiles the files of the map outside OPcache while
 * its map is active, so that OPcache, its file cache included, only ever holds original code: a request of another
 * process, whatever map it started under and whenever it ends, and a later process run under another map, never pick
 * up code of another map from OPcache. OPcache puts its compiler around the others once the modules started and
 * answers from its cache without calling them, so this one goes around OPcache's, at the first request of each process.
 * The compiler it went around (OPcache's, or php's own when OPcache is not there); NULL until then.
 */
static bool ptest_outside_opcache;
static zend_op_array *(*ptest_outside_next_compile_file)(zend_file_handle *file_handle, int type);

/*
 * Whether the file of a handle about to be compiled is one of the map, found as ptest_adopt() finds it. Nothing is
 * opened or reported: the path php opens it by is resolved without opening it, and without a warning, also for a file
 * outside open_basedir.
 */
static bool ptest_in_map(zend_file_handle *handle)
{
	if (handle->opened_path) {
		return zend_hash_exists(&ptest_map, handle->opened_path);
	}
	if (!handle->filename) {
		return false;
	}
	if (handle->type == ZEND_HANDLE_FILENAME) {
		/* Not opened yet (include and require): the path php opens it by. */
		zend_string *resolved = zend_resolve_path(handle->filename);
		bool found = resolved && zend_hash_exists(&ptest_map, resolved);

		if (resolved) {
			zend_string_release(resolved);
		}
		if (found) {
			return true;
		}
	}
	return ptest_find_by_name(ZSTR_VAL(handle->filename)) != NULL;
}

/*
 * A file of the map is compiled by php's own compiler (the one under OPcache's), so that OPcache never receives
 * instrumented code. ptest does not open it: php's compiler opens it through php's opener, as without OPcache, and
 * reports a file that cannot be opened (missing, not readable, outside open_basedir) once. OPcache's opener is left
 * out meanwhile: it answers the open of a file it holds (include_once, require_once) without opening it, for its own
 * compiler to use what it holds, and that answer, a name with nothing opened, is dropped here for php to open.
 */
static zend_op_array *ptest_outside_compile_file(zend_file_handle *handle, int type)
{
	zend_result (*const outer_open)(zend_file_handle *handle) = zend_stream_open_function;
	zend_op_array *volatile op_array = NULL;

	if (PTEST_ELSEWHERE() || !ptest_share_active || handle->buf || !ptest_in_map(handle)) {
		return ptest_outside_next_compile_file(handle, type);
	}
	if (handle->type == ZEND_HANDLE_FILENAME && handle->opened_path) {
		zend_string_release(handle->opened_path);
		handle->opened_path = NULL;
	}
	zend_stream_open_function = ptest_stream_open;
	zend_try {
		op_array = ptest_compile_file(handle, type);
	} zend_catch {
		zend_stream_open_function = outer_open;
		zend_bailout();
	} zend_end_try();
	zend_stream_open_function = outer_open;
	return op_array;
}

/*
 * Keeps the value of the test in the X-Ptest header of a request to a server. Under a map of ptest mutate, takes the
 * token off the ID, and keeps nothing without the token of the run: no client but the tests of the run chooses a mutant,
 * changes the time limit the server was given or has a record written out.
 */
static void ptest_server_tag_from(const char *value, size_t length)
{
	char *token;

	ptest_parse_tag(value, length);
	if (!ptest_share_active || !ptest_share_mutate) {
		ptest_tag_mutant = 0;
		ptest_tag_limit = 0;
		return;
	}
	token = strrchr(ptest_tag_id, '-');
	if (token && ptest_is_share_token(token + 1, strlen(token + 1))) {
		*token = '\0';
		return;
	}
	ptest_tag_id[0] = '\0';
	ptest_tag_mutant = 0;
	ptest_tag_limit = 0;
}

/*
 * For php -S whose variables_order leaves $_SERVER empty: the headers as php's own function returns them. Nothing is
 * read when disable_functions removed it; a function the application preloaded under its name is not called.
 */
static void ptest_server_tag_from_headers(void)
{
	zend_function *headers = zend_hash_str_find_ptr(CG(function_table), ZEND_STRL("getallheaders"));
	zval result;

	if (!headers || headers->type != ZEND_INTERNAL_FUNCTION) {
		return;
	}
	ZVAL_UNDEF(&result);
	zend_call_known_function(headers, NULL, NULL, &result, 0, NULL, NULL);
	if (Z_TYPE(result) == IS_ARRAY) {
		zend_string *name;
		zval *value;

		/* Named as the client sent them, in any case. */
		ZEND_HASH_FOREACH_STR_KEY_VAL(Z_ARRVAL(result), name, value) {
			if (name && zend_string_equals_literal_ci(name, "X-Ptest") && Z_TYPE_P(value) == IS_STRING) {
				ptest_server_tag_from(Z_STRVAL_P(value), Z_STRLEN_P(value));
				break;
			}
		} ZEND_HASH_FOREACH_END();
	}
	zval_ptr_dtor(&result);
}

/* The value of the test of a request to a server, read without changing what the application sees. */
static void ptest_server_tag(void)
{
	zval *server;
	zval *value;

	ptest_tag_id[0] = '\0';
	ptest_tag_mutant = 0;
	ptest_tag_limit = 0;
	if (sapi_module.getenv) {
		/* php-fpm: the parameter of the request itself, which is there also when variables_order leaves $_SERVER empty. */
		const char *parameter = sapi_module.getenv(ZEND_STRL("HTTP_X_PTEST"));

		if (parameter) {
			ptest_server_tag_from(parameter, strlen(parameter));
		}
		return;
	}
	/* php -S gives extensions no way of their own to a header. */
	zend_is_auto_global_str(ZEND_STRL("_SERVER"));
	server = &PG(http_globals)[TRACK_VARS_SERVER];
	if (Z_TYPE_P(server) != IS_ARRAY || zend_hash_num_elements(Z_ARRVAL_P(server)) == 0) {
		ptest_server_tag_from_headers();
		return;
	}
	value = zend_hash_str_find(Z_ARRVAL_P(server), ZEND_STRL("HTTP_X_PTEST"));
	if (value && Z_TYPE_P(value) == IS_STRING) {
		ptest_server_tag_from(Z_STRVAL_P(value), Z_STRLEN_P(value));
	}
}

/* The processes of php -S, read as php -S reads them. */
static zend_long ptest_read_server_workers(void)
{
	const char *text = getenv("PHP_CLI_SERVER_WORKERS");
	zend_long workers = text ? ZEND_ATOL(text) : 0;

	return workers > 1 ? workers : 1;
}

static bool ptest_is_fpm(void)
{
	return strcmp(sapi_module.name, "fpm-fcgi") == 0;
}

/*
 * Reads the php-fpm pool from fpm_get_status(): php-fpm exports nothing of this to extensions in C, and no function
 * tells pm.max_children. The processes are the ones running now, busy or not, counted from "procs"; 1 when they cannot
 * be read (the function is disabled), so that ptest mutate stops rather than trusting a pool that may have one process.
 */
static void ptest_read_pool(void)
{
	zend_function *status = zend_hash_str_find_ptr(CG(function_table), ZEND_STRL("fpm_get_status"));
	zval result;
	zend_long count = 0;

	ptest_server_workers = 1;
	ptest_pool_type[0] = '\0';
	ptest_pool_active = -1;
	if (!status) {
		return;
	}
	ZVAL_UNDEF(&result);
	zend_call_known_function(status, NULL, NULL, &result, 0, NULL, NULL);
	if (Z_TYPE(result) == IS_ARRAY) {
		zval *processes = zend_hash_str_find(Z_ARRVAL(result), ZEND_STRL("procs"));
		zval *type = zend_hash_str_find(Z_ARRVAL(result), ZEND_STRL("process-manager"));
		zval *active = zend_hash_str_find(Z_ARRVAL(result), ZEND_STRL("max-active-processes"));

		if (processes && Z_TYPE_P(processes) == IS_ARRAY) {
			count = zend_hash_num_elements(Z_ARRVAL_P(processes));
		}
		if (type && Z_TYPE_P(type) == IS_STRING && Z_STRLEN_P(type) < sizeof(ptest_pool_type)) {
			memcpy(ptest_pool_type, Z_STRVAL_P(type), Z_STRLEN_P(type) + 1);
		}
		if (active && Z_TYPE_P(active) == IS_LONG) {
			ptest_pool_active = Z_LVAL_P(active);
		}
	}
	zval_ptr_dtor(&result);
	if (count > 1) {
		ptest_server_workers = count;
	}
}

/*
 * Why php-fpm cannot write out the records of a request that carries the value of a test, told once per process in
 * php's log and nowhere in the response. ptest stops by itself when the records do not come back; this names the cause.
 */
static void ptest_tell_setup(const char *format, ...) ZEND_ATTRIBUTE_FORMAT(printf, 1, 2);
static void ptest_tell_setup(const char *format, ...)
{
	static bool told;
	char text[PATH_MAX + 256];
	va_list arguments;

	if (told) {
		return;
	}
	told = true;
	va_start(arguments, format);
	vsnprintf(text, sizeof(text), format, arguments);
	va_end(arguments);
	zend_try {
		php_log_err(text);
	} zend_catch {
		/* The log goes to the Web server, which closed the connection: php finds that by itself at the next output. */
	} zend_end_try();
}

/* ptest.share came with the settings of the pool, which php-fpm gives to its processes after the startup read it. */
static void ptest_check_pool_share(void)
{
	const char *share = zend_ini_string("ptest.share", sizeof("ptest.share") - 1, 0);

	if (!share || !*share) {
		return;
	}
	ptest_server_tag();
	if (ptest_tag_id[0]) {
		ptest_tell_setup("ptest: ptest.share is set in the php-fpm pool configuration, which is too late: php-fpm must have it "
			"when it starts. Pass it with php-fpm -d (or in php.ini or conf.d) and restart php-fpm.");
	}
	ptest_tag_id[0] = '\0';
}

/* Looked at before the script runs, so that the log is not the one the script chose and the request is still open. */
static void ptest_check_writable_share(const char *share)
{
	if (faccessat(AT_FDCWD, share, W_OK | X_OK, AT_EACCESS) != 0) {
		int error = errno;

		ptest_tell_setup("ptest: cannot write to ptest.share (%s): %s. Let the user of the php-fpm pool (uid %ld) write to it.",
			share, strerror(error), (long) geteuid());
	}
}

/* The startup of a server given ptest.share: the class and the hooks are there from the start, the map comes per request. */
static void ptest_share_startup_server(void)
{
	zend_hash_init(&ptest_map, 0, NULL, ptest_entry_free, 1);
	ptest_map_ready = true;
	ptest_server = true;
	ptest_outside_opcache = true;
	if (!ptest_is_fpm()) {
		ptest_server_workers = ptest_read_server_workers();
	}
	ptest_server_share_state();
	ptest_register_coverage_class();
	ptest_class_keys();
	/* The compiler of the files of the map; ptest_outside_compile_file() goes around OPcache's at the first request. */
	ptest_next_compile_file = zend_compile_file;
	ptest_next_stream_open = zend_stream_open_function;
	zend_stream_open_function = ptest_stream_open;
}

/* The startup of another process run with the cli SAPI: the map is read once, as the process runs once. */
static void ptest_share_startup_cli(const char *share)
{
	const char *tag = zend_ini_string("ptest.tag", sizeof("ptest.tag") - 1, 0);

	zend_hash_init(&ptest_map, 0, NULL, ptest_entry_free, 1);
	ptest_map_ready = true;
	if (!ptest_load_share_map(share)) {
		zend_hash_destroy(&ptest_map);
		ptest_map_ready = false;
		return;
	}
	ptest_share_active = true;
	if (tag && *tag) {
		/* No token here: the command line is written by whoever starts the process. */
		ptest_parse_tag(tag, strlen(tag));
	}
	ptest_register_coverage_class();
	if (ptest_share_mutate) {
		ptest_install_operators();
	}
	/* As for a server: the files of the map are compiled by this compiler, outside OPcache (see ptest_outside_compile_file()). */
	ptest_outside_opcache = true;
	ptest_next_compile_file = zend_compile_file;
	ptest_next_stream_open = zend_stream_open_function;
	zend_stream_open_function = ptest_stream_open;
}

static PHP_MINIT_FUNCTION(ptest)
{
	const char *map;
	const char *hits_file;

	(void) type;
#ifdef ZTS
	ptest_first_thread = true;
#endif
	REGISTER_INI_ENTRIES();
	map = zend_ini_string("ptest.map", sizeof("ptest.map") - 1, 0);
	if (!map || !*map) {
		const char *share = zend_ini_string("ptest.share", sizeof("ptest.share") - 1, 0);

		/* Other SAPIs (php-cgi, Apache) are not served: nothing is done, and their startup does not fail. */
		if (share && *share) {
			ptest_share_directory = strdup(share);
		}
		if (ptest_share_directory && strcmp(sapi_module.name, "cli") == 0) {
			ptest_share_startup_cli(ptest_share_directory);
		} else if (ptest_share_directory && (strcmp(sapi_module.name, "cli-server") == 0 || ptest_is_fpm())) {
			ptest_share_startup_server();
		}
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
	if (!ptest_parse_records(zend_ini_string("ptest.records", sizeof("ptest.records") - 1, 0))) {
		zend_error(E_CORE_WARNING, "ptest: ptest.records must be an integer from 0 to %zu", PTEST_MAX_RECORDS);
		return FAILURE;
	}
	zend_hash_init(&ptest_map, 0, NULL, ptest_entry_free, 1);
	ptest_map_ready = true;
	if (!ptest_load_map(map)) {
		/* php does not promise MSHUTDOWN after a failed MINIT. */
		zend_hash_destroy(&ptest_map);
		ptest_map_ready = false;
		return FAILURE;
	}
	ptest_register_coverage_class();
	pthread_atfork(NULL, NULL, ptest_hits_after_fork);
	hits_file = zend_ini_string("ptest.hits_file", sizeof("ptest.hits_file") - 1, 0);
	if (hits_file && *hits_file) {
		ptest_install_hit_writes();
	}
	if (zend_ini_long("ptest.mutate", sizeof("ptest.mutate") - 1, 0)) {
		ptest_install_operators();
	}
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
	if (ptest_outside_next_compile_file && zend_compile_file == ptest_outside_compile_file) {
		zend_compile_file = ptest_outside_next_compile_file;
	}
	if (ptest_next_stream_open && zend_stream_open_function == ptest_stream_open) {
		zend_stream_open_function = ptest_next_stream_open;
	}
	ptest_remove_operators();
	ptest_remove_hit_writes();
	if (ptest_map_ready) {
		zend_hash_destroy(&ptest_map);
		ptest_map_ready = false;
	}
	free(ptest_share_directory);
	ptest_share_directory = NULL;
	UNREGISTER_INI_ENTRIES();
	return SUCCESS;
}

/*
 * The record store in a file (ptest.hits_file), so that ptest reads the lines a worker ran after the worker ended
 * without answering (a fatal error, exit(), killed at the timeout, a crash). The mapping is one anonymous page
 * followed by the file: the string's header ends at the page's end, and its bytes, the records, are the file
 * from offset 0. NULL while the store is php's own memory.
 *
 * php must never free the store, which is not its memory, nor copy it away from the property when the string is
 * shared (a test backing up every static property shares it): instrumented code would then write into the copy,
 * which is not in the file. So the extension holds a reference to the store that it never releases, and writes
 * through the property into the store in place whoever else holds it (ptest_assign_hit). The mapping stays until
 * the process ends.
 */
static char *ptest_shared_base;
static size_t ptest_shared_page;
static size_t ptest_shared_length;
static zend_string *ptest_shared_hits;
/* The property's own slot, which ptest_assign_hit writes through: any other zval holding the store is a copy. */
static zval *ptest_shared_slot;

static zend_string *ptest_map_hits(const char *path)
{
	size_t page = (size_t) sysconf(_SC_PAGESIZE);
	size_t size = (size_t) ptest_records + 1;
	size_t length = (size + page - 1) / page * page;
	char *base;
	zend_string *hits;
	int fd;

	/* Each worker gets a fresh path. Never truncate another worker's mapped records on a collision. */
	fd = open(path, O_RDWR | O_CREAT | O_EXCL | O_CLOEXEC, 0600);
	if (fd < 0) {
		return NULL;
	}
	if (ftruncate(fd, (off_t) size) != 0) {
		close(fd);
		return NULL;
	}
	base = mmap(NULL, page + length, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
	if (base == MAP_FAILED) {
		close(fd);
		return NULL;
	}
	if (mmap(base + page, length, PROT_READ | PROT_WRITE, MAP_SHARED | MAP_FIXED, fd, 0) == MAP_FAILED) {
		munmap(base, page + length);
		close(fd);
		return NULL;
	}
	close(fd);
	hits = (zend_string *) (base + page - offsetof(zend_string, val));
	/* The property's reference and the extension's. */
	GC_SET_REFCOUNT(hits, 2);
	GC_TYPE_INFO(hits) = GC_STRING;
	ZSTR_H(hits) = 0;
	ZSTR_LEN(hits) = (size_t) ptest_records;
	ptest_shared_base = base;
	ptest_shared_page = page;
	ptest_shared_length = length;
	ptest_shared_hits = hits;
	return hits;
}

/*
 * In a forked child (ptest's own fork and the tests' pcntl_fork() alike), the store becomes the child's own memory
 * at the same address, so that the child never writes into the parent's file. It starts empty instead of as a copy
 * of the parent's: copying took about 0.75 ms per MB of records on every fork, and ptest clears the store before
 * each test anyway (the records of the parent's lines are the parent's, not the child's).
 * When the remap fails, the child ends at once with 70 (the worker's code for "cannot continue"): going on would
 * write into the parent's file, or fault if the old range is already gone.
 */
static void ptest_hits_after_fork(void)
{
	static const char message[] = "ptest: a forked child cannot give the record store its own memory; it ends with 70\n";

	if (!ptest_shared_base) {
		return;
	}
	if (mmap(ptest_shared_base + ptest_shared_page, ptest_shared_length, PROT_READ | PROT_WRITE,
			MAP_PRIVATE | MAP_ANONYMOUS | MAP_FIXED, -1, 0) == MAP_FAILED) {
		ssize_t ignored = write(STDERR_FILENO, message, sizeof(message) - 1);

		(void) ignored;
		_exit(70);
	}
}

static bool ptest_hit_writes_installed;
static user_opcode_handler_t ptest_previous_assign_dim;

/*
 * Writes a record into the store in place: `Coverage::$hits[key] = 1` of instrumented code, and `= "\0"` of ptest's
 * PHP library clearing it, with the key a constant or a variable holding an integer within the store. php would
 * copy the store first, as it always holds the extension's reference too. Anything else goes to php as before.
 */
static int ptest_assign_hit(zend_execute_data *execute_data)
{
	const zend_op *opline = EX(opline);
	zval *container;
	zval *key;
	zval *value;
	char byte;

	if (opline->op1_type != IS_VAR || opline->result_type != IS_UNUSED
		|| !(opline->op2_type & (IS_CONST | IS_CV)) || (opline + 1)->op1_type != IS_CONST) {
		goto other;
	}
	/* The property itself, as the fetch of a static property for writing leaves it: an element or a property of
	 * the user's holding the store is a copy, which php separates as before. */
	container = EX_VAR(opline->op1.var);
	if (Z_TYPE_P(container) != IS_INDIRECT || Z_INDIRECT_P(container) != ptest_shared_slot) {
		goto other;
	}
	container = Z_INDIRECT_P(container);
	ZVAL_DEREF(container);
	if (Z_TYPE_P(container) != IS_STRING || Z_STR_P(container) != ptest_shared_hits) {
		goto other;
	}
	key = opline->op2_type == IS_CONST ? RT_CONSTANT(opline, opline->op2) : EX_VAR(opline->op2.var);
	ZVAL_DEREF(key);
	if (Z_TYPE_P(key) != IS_LONG || Z_LVAL_P(key) < 0 || (zend_ulong) Z_LVAL_P(key) >= ZSTR_LEN(ptest_shared_hits)) {
		goto other;
	}
	value = RT_CONSTANT(opline + 1, (opline + 1)->op1);
	if (Z_TYPE_P(value) == IS_LONG && Z_LVAL_P(value) >= 0 && Z_LVAL_P(value) <= 9) {
		byte = (char) ('0' + Z_LVAL_P(value));
	} else if (Z_TYPE_P(value) == IS_STRING && Z_STRLEN_P(value) == 1) {
		byte = Z_STRVAL_P(value)[0];
	} else {
		goto other;
	}
	ZSTR_VAL(ptest_shared_hits)[Z_LVAL_P(key)] = byte;
	zend_string_forget_hash_val(ptest_shared_hits);
	/* Past the OP_DATA that carries the value. */
	EX(opline) = opline + 2;
	return ZEND_USER_OPCODE_CONTINUE;
other:
	return ptest_previous_assign_dim ? ptest_previous_assign_dim(execute_data) : ZEND_USER_OPCODE_DISPATCH;
}

static void ptest_install_hit_writes(void)
{
	ptest_previous_assign_dim = zend_get_user_opcode_handler(ZEND_ASSIGN_DIM);
	zend_set_user_opcode_handler(ZEND_ASSIGN_DIM, ptest_assign_hit);
	ptest_hit_writes_installed = true;
}

/* Only when still ours, as ptest_remove_operators. */
static void ptest_remove_hit_writes(void)
{
	if (ptest_hit_writes_installed && zend_get_user_opcode_handler(ZEND_ASSIGN_DIM) == ptest_assign_hit) {
		zend_set_user_opcode_handler(ZEND_ASSIGN_DIM, ptest_previous_assign_dim);
	}
	ptest_hit_writes_installed = false;
}

/*
 * The record store exists before any PHP file runs, the user's auto_prepend_file included. It is a string of
 * NUL bytes allocated once, so that instrumented code writing "1" at an offset does not grow php's memory.
 * Mutation needs the file even if the worker exits before it can send its records.
 */
static PHP_RINIT_FUNCTION(ptest)
{
	zend_string *hits = NULL;
	const char *path;
	zval value;

	(void) type;
	(void) module_number;
	if (!ptest_coverage_ce) {
		if (ptest_is_fpm() && !PTEST_ELSEWHERE()) {
			ptest_check_pool_share();
		}
		return SUCCESS;
	}
#ifdef ZTS
	if (PTEST_ELSEWHERE()) {
		ptest_tell_thread();
		return SUCCESS;
	}
#endif
	ptest_compiling = NULL;
	if (ptest_outside_opcache && !ptest_outside_next_compile_file) {
		ptest_outside_next_compile_file = zend_compile_file;
		zend_compile_file = ptest_outside_compile_file;
	}
	if (ptest_server) {
		/* Nothing of the previous request stays: its records and mutant were in its own memory. */
		ptest_browser_request = getenv("PTEST_BROWSER_ID") != NULL;
		ptest_browser_path = NULL;
		ptest_hits_slot = NULL;
		ptest_epoch_slot = NULL;
		ptest_recording = false;
		ptest_active = 0;
		ptest_executed = 0;
		ptest_armed = 0;
		ptest_server_refresh(ptest_share_directory);
		ptest_class_visible(ptest_share_active);
		ptest_tag_id[0] = '\0';
		if (ptest_share_active || ptest_is_fpm()) {
			ptest_server_tag();
		}
		if (ptest_tag_id[0] && ptest_is_fpm()) {
			/* Also without a map: a directory the pool cannot enter hides the map as well. */
			ptest_check_writable_share(ptest_share_directory);
		}
		if (!ptest_share_active) {
			ptest_tag_id[0] = '\0';
			return SUCCESS;
		}
		if (ptest_tag_id[0] && ptest_is_fpm()) {
			ptest_read_pool();
		}
	}
	path = zend_ini_string("ptest.hits_file", sizeof("ptest.hits_file") - 1, 0);
	if (path && *path) {
		hits = ptest_map_hits(path);
		if (!hits && zend_ini_long("ptest.mutate", sizeof("ptest.mutate") - 1, 0)) {
			php_error_docref(NULL, E_WARNING, "ptest: cannot map ptest.hits_file");
			return FAILURE;
		}
	}
	if (!hits) {
		hits = zend_string_alloc((size_t) ptest_records, 0);
		memset(ZSTR_VAL(hits), 0, (size_t) ptest_records + 1);
	}
	ZVAL_STR(&value, hits);
	zend_update_static_property(ptest_coverage_ce, "hits", sizeof("hits") - 1, &value);
	zval_ptr_dtor(&value);
	ptest_shared_slot = NULL;
	{
		zend_string *name = zend_string_init("hits", sizeof("hits") - 1, 0);
		zend_string *epoch = zend_string_init("t", sizeof("t") - 1, 0);

		/* The class's static properties live until the request ends, so the slots stay where they are. */
		ptest_hits_slot = zend_std_get_static_property(ptest_coverage_ce, name, BP_VAR_R);
		ptest_epoch_slot = zend_std_get_static_property(ptest_coverage_ce, epoch, BP_VAR_R);
		zend_string_release(name);
		zend_string_release(epoch);
	}
	if (hits == ptest_shared_hits) {
		ptest_shared_slot = ptest_hits_slot;
	}
	if (ptest_share_active && ptest_share_mutate) {
		/* The operators the process runs, and the runs of the mutant the test made active, go to the test. */
		ptest_active = ptest_tag_mutant;
		ptest_executed = 0;
		if (!ptest_recording) {
			zend_hash_init(&ptest_ran, 64, NULL, NULL, 0);
			ptest_recording = true;
		}
		if (ptest_tag_mutant > 0 && ptest_tag_limit > 0) {
			/* A mutant that never ends must not keep the process: php's own limit (max_execution_time) stops it.
			 * A runtime change of the setting lasts until the request ends. Changed as the system does: a value the
			 * php-fpm pool fixed (php_admin_value) refuses the change of a user. */
			char seconds[32];
			zend_string *name = zend_string_init("max_execution_time", sizeof("max_execution_time") - 1, 0);
			zend_ini_entry *entry;

			snprintf(seconds, sizeof(seconds), ZEND_LONG_FMT, ptest_tag_limit);
			zend_alter_ini_entry_chars(name, seconds, strlen(seconds), PHP_INI_SYSTEM, PHP_INI_STAGE_RUNTIME);
			/* OPcache compiles ini_get() of a setting only the system may change to its value, and keeps that code
			 * for later requests. Until this request ends (php then puts both the value and the permission back),
			 * the setting is not such a one, and a user (set_time_limit()) still cannot change it. */
			entry = zend_hash_find_ptr(EG(ini_directives), name);
			if (entry && entry->modified && entry->modifiable == ZEND_INI_SYSTEM) {
				entry->modifiable = ZEND_INI_SYSTEM | ZEND_INI_PERDIR;
			}
			zend_string_release(name);
		}
	}
	return SUCCESS;
}

static PHP_RSHUTDOWN_FUNCTION(ptest)
{
	(void) type;
	(void) module_number;
	if (PTEST_ELSEWHERE()) {
		return SUCCESS;
	}
	if (ptest_share_active) {
		ptest_write_out();
	}
	if (ptest_server) {
		ptest_server_settle();
		ptest_class_visible(true);
		ptest_recording = false;
	}
	ptest_branches_shutdown();
	return SUCCESS;
}

/* The functions of the fork of ptest mutate (docs/spec/extension.md, 役割): called only by ptest's PHP library. */
#include "ext/standard/basic_functions.h"
#include <sys/wait.h>

ZEND_BEGIN_ARG_WITH_RETURN_TYPE_INFO_EX(arginfo_ptest_fork, 0, 0, IS_LONG, 0)
ZEND_END_ARG_INFO()

/*
 * Ptest\Internal\fork(): the child's pid in the parent, 0 in the child, -errno when fork() fails. The child is set up
 * as pcntl_fork() sets it up (php_child_init()), and starts with no shutdown function: the table the parent
 * registered is left untouched (not freed, so that nothing it holds is destroyed in the child).
 */
PHP_FUNCTION(fork)
{
	pid_t pid;

	ZEND_PARSE_PARAMETERS_NONE();
	pid = fork();
	if (pid < 0) {
		RETURN_LONG(-(zend_long) errno);
	}
	if (pid == 0) {
		php_child_init();
		BG(user_shutdown_function_names) = NULL;
	}
	RETURN_LONG((zend_long) pid);
}

ZEND_BEGIN_ARG_WITH_RETURN_TYPE_MASK_EX(arginfo_ptest_wait, 0, 1, MAY_BE_ARRAY | MAY_BE_LONG)
	ZEND_ARG_TYPE_INFO(0, pid, IS_LONG, 0)
ZEND_END_ARG_INFO()

/* Ptest\Internal\wait(int $pid): waits for the child; ['exited' => code|null, 'signal' => number|null], or -errno. */
PHP_FUNCTION(wait)
{
	zend_long pid;
	int status = 0;
	pid_t got;

	ZEND_PARSE_PARAMETERS_START(1, 1)
		Z_PARAM_LONG(pid)
	ZEND_PARSE_PARAMETERS_END();
	do {
		got = waitpid((pid_t) pid, &status, 0);
	} while (got < 0 && errno == EINTR);
	if (got < 0) {
		RETURN_LONG(-(zend_long) errno);
	}
	array_init(return_value);
	if (WIFEXITED(status)) {
		add_assoc_long(return_value, "exited", WEXITSTATUS(status));
	} else {
		add_assoc_null(return_value, "exited");
	}
	if (WIFSIGNALED(status)) {
		add_assoc_long(return_value, "signal", WTERMSIG(status));
	} else {
		add_assoc_null(return_value, "signal");
	}
}

ZEND_BEGIN_ARG_WITH_RETURN_TYPE_INFO_EX(arginfo_ptest_exit_now, 0, 1, IS_NEVER, 0)
	ZEND_ARG_TYPE_INFO(0, code, IS_LONG, 0)
ZEND_END_ARG_INFO()

/* Ptest\Internal\exit_now(int $code): _exit(), past PHP's shutdown (shutdown functions, destructors, buffers). */
PHP_FUNCTION(exit_now)
{
	zend_long code;

	(void) return_value;
	ZEND_PARSE_PARAMETERS_START(1, 1)
		Z_PARAM_LONG(code)
	ZEND_PARSE_PARAMETERS_END();
	_exit((int) (code & 0xff));
}

static const zend_function_entry ptest_functions[] = {
	ZEND_NS_FE("Ptest\\Internal", fork, arginfo_ptest_fork)
	ZEND_NS_FE("Ptest\\Internal", wait, arginfo_ptest_wait)
	ZEND_NS_FE("Ptest\\Internal", exit_now, arginfo_ptest_exit_now)
	ZEND_FE_END
};

zend_module_entry ptest_module_entry = {
	STANDARD_MODULE_HEADER,
	"ptest",
	ptest_functions,
	PHP_MINIT(ptest),
	PHP_MSHUTDOWN(ptest),
	PHP_RINIT(ptest),
	PHP_RSHUTDOWN(ptest),
	NULL,
	PHP_PTEST_VERSION,
	STANDARD_MODULE_PROPERTIES
};

#ifdef COMPILE_DL_PTEST
ZEND_GET_MODULE(ptest)
#endif
