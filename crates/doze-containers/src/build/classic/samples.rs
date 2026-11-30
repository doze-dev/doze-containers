//! Dockerfiles in the shapes real projects write them, for the parser's tests. Real files from elsewhere are read
//! by the ignored test `real_dockerfiles_on_this_machine` (`DOZE_DOCKERFILES=<dir>`).

pub(crate) const ALL: &[(&str, &str)] = &[
    ("go-multistage", GO),
    ("node-app", NODE),
    ("python-service", PYTHON),
    ("windows-escape", WINDOWS),
    ("static-scratch", SCRATCH),
];

const GO: &str = r#"# syntax=docker/dockerfile:1
ARG GO_VERSION=1.22
FROM --platform=$BUILDPLATFORM golang:${GO_VERSION}-alpine AS builder
WORKDIR /src
COPY go.mod go.sum ./
RUN go mod download
COPY . .
ARG TARGETOS TARGETARCH
RUN CGO_ENABLED=0 GOOS=$TARGETOS GOARCH=$TARGETARCH \
    go build -trimpath -ldflags="-s -w" -o /out/app ./cmd/app

FROM gcr.io/distroless/static:nonroot
COPY --from=builder /out/app /app
USER nonroot:nonroot
EXPOSE 8080/tcp
ENTRYPOINT ["/app"]
"#;

const NODE: &str = r#"FROM node:22-slim
LABEL org.opencontainers.image.source="https://example.invalid/app" \
      org.opencontainers.image.description="An app"
ENV NODE_ENV=production \
    PORT=3000
WORKDIR /usr/src/app
COPY --chown=node:node package*.json ./
RUN npm ci --omit=dev \
 && npm cache clean --force
COPY --chown=node:node . .
USER node
HEALTHCHECK --interval=30s --timeout=3s --start-period=5s --retries=3 \
  CMD node -e "require('http').get('http://localhost:3000/health', r => process.exit(r.statusCode === 200 ? 0 : 1))"
EXPOSE 3000
CMD [ "node", "server.js" ]
"#;

const PYTHON: &str = r#"FROM python:3.12-slim AS base

ENV PYTHONDONTWRITEBYTECODE=1
ENV PYTHONUNBUFFERED 1

RUN set -eux; \
	apt-get update; \
	apt-get install -y --no-install-recommends \
		build-essential \
# comments inside a continued RUN are skipped
		libpq-dev \
	; \
	rm -rf /var/lib/apt/lists/*

WORKDIR /app
COPY requirements.txt .
RUN pip install --no-cache-dir -r requirements.txt
COPY ["src/", "/app/src/"]
VOLUME /app/data
STOPSIGNAL SIGINT
SHELL ["/bin/bash", "-o", "pipefail", "-c"]
RUN echo "ready" | tee /app/ready
ONBUILD COPY . /app/extra
CMD ["gunicorn", "-b", "0.0.0.0:8000", "app:app"]
"#;

const WINDOWS: &str = "# escape=`\n\
FROM mcr.microsoft.com/windows/servercore:ltsc2022\n\
SHELL [\"powershell\", \"-Command\", \"$ErrorActionPreference = 'Stop';\"]\n\
RUN New-Item -ItemType Directory C:\\app ; `\n\
    Set-Location C:\\app\n\
COPY app\\ C:\\app\\\n\
WORKDIR C:\\app\n\
CMD [\"C:\\\\app\\\\run.exe\"]\n";

const SCRATCH: &str = r#"FROM alpine:3.20 AS certs
RUN apk add --no-cache ca-certificates
FROM scratch
COPY --from=certs /etc/ssl/certs/ca-certificates.crt /etc/ssl/certs/
ADD rootfs.tar.gz /
MAINTAINER someone <someone@example.invalid>
ENTRYPOINT [ "/bin/tool" ]
"#;
