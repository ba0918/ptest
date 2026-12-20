#ifndef PHP_PTEST_H
#define PHP_PTEST_H

/*
 * Follows the version in [workspace.package] of the repository's Cargo.toml, which is the canonical one;
 * a test of the repository checks that the two agree. ptest accepts exactly the version of ext/ it was
 * built with, because the settings and the map format it passes are a contract between the two.
 */
#define PHP_PTEST_VERSION "0.2.0"

extern zend_module_entry ptest_module_entry;
#define phpext_ptest_ptr &ptest_module_entry

#endif
