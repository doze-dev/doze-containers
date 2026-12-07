// What the helper's Swift reaches of the C resolver: libresolv's dns.h (`dns_open`, `dns_query`: the system's
// resolver configuration, split DNS and /etc/resolver included) and the resolver's last error.
#include <dns.h>
#include <netdb.h>
static inline int doze_h_errno(void) { return h_errno; }
