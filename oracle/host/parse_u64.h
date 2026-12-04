#ifndef PSIV_ORACLE_PARSE_U64_H
#define PSIV_ORACLE_PARSE_U64_H

#include <ctype.h>
#include <errno.h>
#include <stdint.h>
#include <stdlib.h>

/* Parses the unsigned number at the start of `text` in `base` (10 or 16) and
 * succeeds only when it ends exactly at `stop` (`'\0'` for the whole string).
 * Unlike a bare strtoull it rejects an empty number, a sign or leading space
 * (strtoull would wrap "-1" to UINT64_MAX), an out-of-range value, and any
 * trailing characters. Returns 0 and stores the value, or -1. */
static inline int parse_u64(const char *text, int base, char stop,
                            uint64_t *value)
{
	unsigned long long parsed;
	char *end;

	if (!text || !(base == 16 ? isxdigit((unsigned char)text[0])
	                          : isdigit((unsigned char)text[0])))
		return -1;
	errno = 0;
	parsed = strtoull(text, &end, base);
	if (errno == ERANGE || *end != stop)
		return -1;
	*value = (uint64_t)parsed;
	return 0;
}

#endif
