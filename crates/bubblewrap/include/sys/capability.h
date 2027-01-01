/* The part of libcap that bubblewrap uses, so that no libcap has to be installed. */
#pragma once

#include <linux/capability.h>

typedef int cap_value_t;

/* In the C library, which declares them nowhere. */
int capget (cap_user_header_t header, cap_user_data_t data);
int capset (cap_user_header_t header, const cap_user_data_t data);

/* The factory only ever drops ALL, which bubblewrap knows by itself. */
static inline int
cap_from_name (const char *name, cap_value_t *value)
{
  (void) name;
  (void) value;
  return -1;
}
