from lib import *

CASES = {
    "valkey": ("valkey/valkey:9-alpine", {6379: 16379}, probe_valkey, [], None),
    "nginx": ("nginx:alpine", {80: 18080}, probe_http, [], None),
    "postgres": ("postgres:17-alpine", {5432: 15432}, probe_pg, ["POSTGRES_HOST_AUTH_METHOD=trust"], None),
    "node": ("node:22-alpine", {3000: 13000}, probe_http, [], ["node", "-e", "require('http').createServer((q,r)=>r.end('ok')).listen(3000)"]),
}
