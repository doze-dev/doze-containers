FROM alpine:3.20 AS build
RUN --mount=type=cache,target=/var/cache/apk apk add --no-cache curl >/dev/null 2>&1; echo built > /out.txt
RUN --mount=type=secret,id=tok sh -c 'test -f /run/secrets/tok && echo has-secret >> /out.txt || true'
FROM alpine:3.20
COPY --from=build /out.txt /out.txt
CMD ["sh","-c","cat /out.txt; sleep 300"]
