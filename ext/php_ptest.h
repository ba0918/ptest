#ifndef PHP_PTEST_H
#define PHP_PTEST_H

/*
 * The only place the version is written. ptest accepts exactly the version of ext/ it was built with,
 * because the settings and the map format it passes are a contract between the two.
 */
#define PHP_PTEST_VERSION "0.4.0"

extern zend_module_entry ptest_module_entry;
#define phpext_ptest_ptr &ptest_module_entry

#endif
