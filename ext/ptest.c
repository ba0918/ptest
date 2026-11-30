/*
 * The ptest extension (docs/spec/extension.md).
 *
 * Without ptest.map it does nothing at all: ptest passes the settings only to the php workers of a run that
 * executes instrumented code, and a php that loads the extension through its own configuration must behave as
 * if it were not there.
 *
 * With ptest.map, when php compiles a file whose real path is in the map, php opens and reads the original as
 * it always does, and only the bytes handed to the compiler are replaced by the instrumented code. php keeps
 * naming the file by the original path, so __FILE__, errors, get_included_files() and the resources stay those
 * of the original.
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
/* Points into the map, which lives until the module shuts down. */
static const char *ptest_first_skipped[PTEST_REASONS];

static HashTable ptest_map;
static bool ptest_map_ready;
static zend_long ptest_records;
static zend_class_entry *ptest_coverage_ce;
static zend_op_array *(*ptest_next_compile_file)(zend_file_handle *file_handle, int type);

/*
 * The instrumented code read with malloc() while php's own buffer for it is being replaced. Kept here, not on
 * the stack, so that it can be freed at the end of the request if emalloc() bails out on memory_limit.
 */
static char *ptest_pending;

PHP_INI_BEGIN()
	PHP_INI_ENTRY("ptest.map", "", PHP_INI_SYSTEM, NULL)
	PHP_INI_ENTRY("ptest.records", "0", PHP_INI_SYSTEM, NULL)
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
	int fd = open(path, O_RDONLY | O_CLOEXEC);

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

static bool ptest_parse_records(const char *text)
{
	size_t value;

	if (!text || !ptest_parse_length(text, &value) || value > ZSTR_MAX_LEN) {
		return false;
	}
	ptest_records = (zend_long) value;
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

/* The real path of dir/name, when dir is a plain directory (possibly written as file://); NULL otherwise. */
static zend_string *ptest_realpath_in(const char *dir, size_t dir_length, const char *name, size_t length)
{
	char path[MAXPATHLEN];
	size_t scheme = ptest_scheme_length(dir);
	char *real;
	zend_string *resolved;

	if (scheme) {
		if (scheme != 7 || strncasecmp(dir, "file://", 7) != 0) {
			return NULL;
		}
		dir += 7;
		dir_length -= 7;
	}
	if (dir_length + 1 + length + 1 > sizeof(path)) {
		return NULL;
	}
	memcpy(path, dir, dir_length);
	path[dir_length] = '/';
	memcpy(path + dir_length + 1, name, length);
	path[dir_length + 1 + length] = '\0';
	real = tsrm_realpath(path, NULL);
	if (!real) {
		return NULL;
	}
	resolved = zend_string_init(real, strlen(real), 0);
	efree(real);
	return resolved;
}

/*
 * php_resolve_path() for a name searched in the include_path, looking only at plain directories. php asks the
 * stream wrappers in the include_path whether the file exists (url_stat), and it asks once more when it opens the
 * file; for a wrapper of the user that would be a call more than without this extension. A file that php finds
 * through such a wrapper is not a file of the map anyway, and is told apart after php has read it.
 */
static zend_string *ptest_resolve_plain(const char *name, size_t length)
{
	const char *entry = PG(include_path);
	zend_string *executed;

	while (entry && *entry) {
		const char *end = strchr(entry + ptest_scheme_length(entry), DEFAULT_DIR_SEPARATOR);
		size_t entry_length = end ? (size_t) (end - entry) : strlen(entry);
		zend_string *resolved = ptest_realpath_in(entry, entry_length, name, length);

		if (resolved) {
			return resolved;
		}
		entry = end ? end + 1 : NULL;
	}
	/* php's fallback: the directory of the script being executed. */
	if (zend_is_executing() && (executed = zend_get_executed_filename_ex()) != NULL) {
		size_t dir_length = ZSTR_LEN(executed);

		while (dir_length > 0 && !IS_SLASH(ZSTR_VAL(executed)[dir_length - 1])) {
			dir_length--;
		}
		if (dir_length > 1) {
			return ptest_realpath_in(ZSTR_VAL(executed), dir_length - 1, name, length);
		}
	}
	return NULL;
}

/*
 * The real path php would give the file, decided from the name alone. Nothing is opened or read here: phar
 * replaces the reader or the whole handle of its archives in its own hook, so a file that is not in the map must
 * reach the next hook exactly as php made it.
 */
static zend_string *ptest_resolve(const char *name, size_t length)
{
	zend_string *text;
	zend_string *resolved;

	/* php://filter opens the path after "/resource=" with php's own wrappers (main/streams, php_fopen_wrapper.c). */
	if (length > 13 && strncasecmp(name, "php://filter/", 13) == 0) {
		const char *resource = strstr(name + 6, "/resource=");

		return resource ? ptest_resolve(resource + 10, length - (size_t) (resource + 10 - name)) : NULL;
	}
	if (PG(include_path) && strstr(PG(include_path), "://") && !ptest_scheme_length(name) && !IS_ABSOLUTE_PATH(name, length)
		&& !(name[0] == '.' && (IS_SLASH(name[1]) || (name[1] == '.' && IS_SLASH(name[2]))))) {
		return ptest_resolve_plain(name, length);
	}
	text = zend_string_init(name, length, 0);
	resolved = zend_resolve_path(text);
	zend_string_release(text);
	return resolved;
}

static ptest_entry *ptest_lookup(const zend_file_handle *handle)
{
	zend_string *path;
	ptest_entry *entry;

	if (handle->opened_path) {
		return zend_hash_find_ptr(&ptest_map, handle->opened_path);
	}
	if (!handle->filename) {
		return NULL;
	}
	path = ptest_resolve(ZSTR_VAL(handle->filename), ZSTR_LEN(handle->filename));
	if (!path) {
		return NULL;
	}
	entry = zend_hash_find_ptr(&ptest_map, path);
	zend_string_release(path);
	return entry;
}

/* Whether php read the bytes itself: through its plain file wrapper, with no stream filter in between. */
static bool ptest_read_by_php(const zend_file_handle *handle)
{
	const php_stream *stream;

	if (handle->type != ZEND_HANDLE_STREAM || handle->handle.stream.reader != (zend_stream_reader_t) _php_stream_read) {
		return false;
	}
	stream = handle->handle.stream.handle;
	return stream->wrapper == &php_plain_files_wrapper && !stream->readfilters.head;
}

static void ptest_skip(ptest_reason reason, const ptest_entry *entry)
{
	if (ptest_skipped[reason]++ == 0) {
		ptest_first_skipped[reason] = entry->original;
	}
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

/* Puts code in place of php's buffer, laid out as zend_stream_fixup() makes it (ZEND_MMAP_AHEAD zero bytes after). */
static void ptest_replace_buffer(zend_file_handle *handle, char *code, size_t length)
{
	char *buffer;

	/* Freed first, so that php's memory never holds the original and the instrumented code at once. */
	efree(handle->buf);
	handle->buf = NULL;
	handle->len = 0;
	ptest_pending = code;
	buffer = safe_emalloc(1, length, ZEND_MMAP_AHEAD);
	ptest_pending = NULL;
	memcpy(buffer, code, length);
	memset(buffer + length, 0, ZEND_MMAP_AHEAD);
	free(code);
	handle->buf = buffer;
	handle->len = length;
}

static zend_op_array *ptest_compile_file(zend_file_handle *handle, int type)
{
	ptest_entry *entry;
	char *buffer;
	size_t length;
	char *code;

	/*
	 * The primary script is opened by the SAPI, not by php's include machinery, and a buffer that is already
	 * filled was read by someone else: neither is what the map describes.
	 */
	if (handle->primary_script || handle->buf) {
		return ptest_next_compile_file(handle, type);
	}
	entry = ptest_lookup(handle);
	if (!entry || EG(exception)) {
		return ptest_next_compile_file(handle, type);
	}
	if (zend_stream_fixup(handle, &buffer, &length) == FAILURE) {
		/*
		 * The rest of what compile_file() does when the open fails (Zend/zend_language_scanner.l). Calling it
		 * would open the file a second time and warn twice.
		 */
		zend_llist_add_element(&CG(open_files), handle);
		handle->in_list = 1;
		if (!EG(exception)) {
			zend_message_dispatcher(type == ZEND_REQUIRE ? ZMSG_FAILED_REQUIRE_FOPEN : ZMSG_FAILED_INCLUDE_FOPEN,
				ZSTR_VAL(handle->filename));
		}
		return NULL;
	}
	if (!ptest_read_by_php(handle)) {
		/* A stream wrapper or filter of the user produced these bytes: they win. */
		ptest_skip(PTEST_WRAPPER, entry);
		return ptest_next_compile_file(handle, type);
	}
	if (!handle->opened_path || !zend_string_equals_cstr(handle->opened_path, entry->original, strlen(entry->original))) {
		/* php found another file than the name pointed to before it was opened: not one of the map. */
		return ptest_next_compile_file(handle, type);
	}
	if (length != entry->original_length || XXH64(buffer, length, 0) != entry->original_hash) {
		/* The file changed after ptest instrumented it: what php read now is what runs. */
		ptest_skip(PTEST_CHANGED, entry);
		return ptest_next_compile_file(handle, type);
	}
	code = ptest_read_instrumented(entry);
	if (!code) {
		return ptest_next_compile_file(handle, type);
	}
	ptest_replace_buffer(handle, code, entry->instrumented_length);
	ptest_substituted++;
	return ptest_next_compile_file(handle, type);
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
		zend_error(E_CORE_WARNING, "ptest: ptest.records must be a non-negative integer");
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
	/*
	 * Installed last, so that this hook runs before the ones of the modules started earlier (phar) and hands them
	 * the handle untouched for every file that is not in the map.
	 */
	ptest_next_compile_file = zend_compile_file;
	zend_compile_file = ptest_compile_file;
	return SUCCESS;
}

static PHP_MSHUTDOWN_FUNCTION(ptest)
{
	(void) type;
	if (ptest_next_compile_file) {
		zend_compile_file = ptest_next_compile_file;
		ptest_next_compile_file = NULL;
	}
	if (ptest_map_ready) {
		zend_hash_destroy(&ptest_map);
		ptest_map_ready = false;
	}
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
	hits = zend_string_alloc((size_t) ptest_records, 0);
	memset(ZSTR_VAL(hits), 0, (size_t) ptest_records + 1);
	ZVAL_STR(&value, hits);
	zend_update_static_property(ptest_coverage_ce, "hits", sizeof("hits") - 1, &value);
	zval_ptr_dtor(&value);
	return SUCCESS;
}

static PHP_RSHUTDOWN_FUNCTION(ptest)
{
	(void) type;
	(void) module_number;
	/* Left behind only when emalloc() bailed out in the middle of ptest_replace_buffer(). */
	free(ptest_pending);
	ptest_pending = NULL;
	return SUCCESS;
}

zend_module_entry ptest_module_entry = {
	STANDARD_MODULE_HEADER,
	"ptest",
	NULL,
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
