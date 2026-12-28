/* Verify the configured header of the libxml2 static archive. */
#include <libxml/xmlversion.h>

#if !defined(LIBXML_VERSION) || LIBXML_VERSION != 21504
#error "LIBXML_VERSION 21504 (2.15.4) required"
#endif
#ifndef LIBXML_SCHEMAS_ENABLED
#error "LIBXML_SCHEMAS_ENABLED required"
#endif
#ifdef LIBXML_READER_ENABLED
#error "LIBXML_READER_ENABLED forbidden"
#endif
#ifdef LIBXML_SCHEMATRON_ENABLED
#error "LIBXML_SCHEMATRON_ENABLED forbidden"
#endif
#ifdef LIBXML_XINCLUDE_ENABLED
#error "LIBXML_XINCLUDE_ENABLED forbidden"
#endif
#ifdef LIBXML_HTTP_ENABLED
#error "LIBXML_HTTP_ENABLED forbidden"
#endif
#ifdef LIBXML_HTTP_STUBS_ENABLED
#error "LIBXML_HTTP_STUBS_ENABLED forbidden"
#endif
#ifdef LIBXML_FTP_ENABLED
#error "LIBXML_FTP_ENABLED forbidden"
#endif
#ifdef LIBXML_CATALOG_ENABLED
#error "LIBXML_CATALOG_ENABLED forbidden"
#endif
#ifdef LIBXML_XPATH_ENABLED
#error "LIBXML_XPATH_ENABLED forbidden"
#endif
#ifdef LIBXML_RELAXNG_ENABLED
#error "LIBXML_RELAXNG_ENABLED forbidden"
#endif

int aifina_xmlversion_probe(void) { return 0; }
