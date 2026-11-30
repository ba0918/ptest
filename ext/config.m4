PHP_ARG_ENABLE([ptest],
  [whether to enable the ptest extension],
  [AS_HELP_STRING([--enable-ptest], [Enable the ptest extension])],
  [yes])

if test "$PHP_PTEST" != "no"; then
  PHP_NEW_EXTENSION([ptest], [ptest.c], [$ext_shared])
fi
