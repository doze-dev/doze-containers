// Testcontainers for Go against a Docker-compatible engine (DOCKER_HOST, or the host Testcontainers finds): what
// the library detects of the engine, a container's life with an HTTP wait, the log, port and health waits, the
// Postgres module (with its snapshot and restore), a network alias, and Ryuk on throughout. Go is the test
// subject here, not tooling. Ryuk's reaping of what a test leaves is reap.sh (with reap/main.go).
//
//   cd spikes/e0-containers/parity/testcontainers
//   DOCKER_HOST=unix://<engine>/docker.sock go test -count=1 -v .
//   go build -o /tmp/reap ./reap && DOCKER_HOST=unix://<engine>/docker.sock ./reap.sh /tmp/reap
//   (Linux: GOOS=linux go test -c, then run the binary with DOCKER_HOST set; no Go on the host needed.)
package testcontainers

import (
	"bytes"
	"context"
	"database/sql"
	"fmt"
	"io"
	"net"
	"net/http"
	"os"
	"strings"
	"testing"
	"time"

	_ "github.com/lib/pq"
	"github.com/testcontainers/testcontainers-go"
	"github.com/testcontainers/testcontainers-go/modules/postgres"
	"github.com/testcontainers/testcontainers-go/network"
	"github.com/moby/moby/api/types/container"
	"github.com/moby/moby/client"
	"github.com/testcontainers/testcontainers-go/wait"
)

const (
	alpine = "public.ecr.aws/docker/library/alpine:3.20"
	nginx  = "public.ecr.aws/docker/library/nginx:1.27-alpine"
	redis  = "public.ecr.aws/docker/library/redis:7-alpine"
	pg     = "public.ecr.aws/docker/library/postgres:16-alpine"
)

func took(t *testing.T, what string, since time.Time) {
	t.Logf("%s: %d ms", what, time.Since(since).Milliseconds())
}

func TestEngineDetected(t *testing.T) {
	ctx := context.Background()
	provider, err := testcontainers.NewDockerProvider()
	if err != nil {
		t.Fatal(err)
	}
	defer provider.Close()
	host, err := provider.DaemonHost(ctx)
	if err != nil {
		t.Fatal(err)
	}
	want := "localhost"
	if o := os.Getenv("TESTCONTAINERS_HOST_OVERRIDE"); o != "" {
		want = o
	}
	if host != want {
		t.Fatalf("daemon host %q, want %q", host, want)
	}
	info, err := provider.Client().Info(ctx, client.InfoOptions{})
	if err != nil {
		t.Fatal(err)
	}
	t.Logf("daemon host %s; server %s; OS %s; %d CPUs", host, info.Info.ServerVersion, info.Info.OperatingSystem, info.Info.NCPU)
}

func TestLifecycleAndHTTPWait(t *testing.T) {
	ctx := context.Background()
	start := time.Now()
	c, err := testcontainers.GenericContainer(ctx, testcontainers.GenericContainerRequest{
		ContainerRequest: testcontainers.ContainerRequest{
			Image:        nginx,
			ExposedPorts: []string{"80/tcp"},
			Labels:       map[string]string{"tccheck": "lifecycle"},
			WaitingFor:   wait.ForHTTP("/").WithPort("80/tcp").WithStartupTimeout(60 * time.Second),
		},
		Started: true,
	})
	if err != nil {
		t.Fatal(err)
	}
	took(t, "nginx up and answering", start)
	defer func() { _ = c.Terminate(ctx) }()
	endpoint, err := c.PortEndpoint(ctx, "80/tcp", "http")
	if err != nil {
		t.Fatal(err)
	}
	res, err := http.Get(endpoint)
	if err != nil || res.StatusCode != 200 {
		t.Fatalf("GET %s: %v %v", endpoint, err, res)
	}
	res.Body.Close()

	code, out, err := c.Exec(ctx, []string{"sh", "-c", "echo hi; exit 3"})
	if err != nil || code != 3 {
		t.Fatalf("exec: code %d err %v", code, err)
	}
	b, _ := io.ReadAll(out)
	if !strings.Contains(string(b), "hi") {
		t.Fatalf("exec output %q", b)
	}

	if err := c.CopyToContainer(ctx, []byte("<h1>from the test</h1>"), "/usr/share/nginx/html/t.html", 0o644); err != nil {
		t.Fatal(err)
	}
	res, err = http.Get(endpoint + "/t.html")
	if err != nil {
		t.Fatal(err)
	}
	body, _ := io.ReadAll(res.Body)
	res.Body.Close()
	if !strings.Contains(string(body), "from the test") {
		t.Fatalf("copied page: %q", body)
	}
	rc, err := c.CopyFileFromContainer(ctx, "/etc/nginx/nginx.conf")
	if err != nil {
		t.Fatal(err)
	}
	conf, _ := io.ReadAll(rc)
	rc.Close()
	if !bytes.Contains(conf, []byte("http {")) {
		t.Fatalf("nginx.conf: %q", conf)
	}

	logs, err := c.Logs(ctx)
	if err != nil {
		t.Fatal(err)
	}
	lb, _ := io.ReadAll(logs)
	if !strings.Contains(string(lb), "GET /t.html") {
		t.Fatalf("logs lack the request: %q", lb)
	}

	stop := 2 * time.Second
	if err := c.Stop(ctx, &stop); err != nil {
		t.Fatal(err)
	}
	st, err := c.State(ctx)
	if err != nil || st.Running {
		t.Fatalf("after stop: %+v %v", st, err)
	}
	if err := c.Start(ctx); err != nil {
		t.Fatal(err)
	}
	// A restarted container may get another host port; the library asks again.
	endpoint, err = c.PortEndpoint(ctx, "80/tcp", "http")
	if err != nil {
		t.Fatal(err)
	}
	res, err = http.Get(endpoint)
	if err != nil || res.StatusCode != 200 {
		t.Fatalf("after restart GET %s: %v %v", endpoint, err, res)
	}
	res.Body.Close()
	start = time.Now()
	if err := c.Terminate(ctx); err != nil {
		t.Fatal(err)
	}
	took(t, "terminate", start)
}

func TestLogWait(t *testing.T) {
	ctx := context.Background()
	start := time.Now()
	c, err := testcontainers.GenericContainer(ctx, testcontainers.GenericContainerRequest{
		ContainerRequest: testcontainers.ContainerRequest{
			Image:      alpine,
			Cmd:        []string{"sh", "-c", "sleep 1; echo starting; sleep 1; echo ready to go; exec sleep 300"},
			WaitingFor: wait.ForLog("ready to go").WithStartupTimeout(30 * time.Second),
		},
		Started: true,
	})
	if err != nil {
		t.Fatal(err)
	}
	defer func() { _ = c.Terminate(ctx) }()
	if d := time.Since(start); d < 2*time.Second {
		t.Fatalf("the wait ended after %v, before the line", d)
	}
	took(t, "log wait (the line comes after 2 s)", start)
	// Occurrence: the second of two lines.
	start = time.Now()
	c2, err := testcontainers.GenericContainer(ctx, testcontainers.GenericContainerRequest{
		ContainerRequest: testcontainers.ContainerRequest{
			Image:      alpine,
			Cmd:        []string{"sh", "-c", "echo tick; sleep 1; echo tick; exec sleep 300"},
			WaitingFor: wait.ForLog("tick").WithOccurrence(2).WithStartupTimeout(30 * time.Second),
		},
		Started: true,
	})
	if err != nil {
		t.Fatal(err)
	}
	defer func() { _ = c2.Terminate(ctx) }()
	if d := time.Since(start); d < time.Second {
		t.Fatalf("the second line came after 1 s; the wait ended after %v", d)
	}
}

func TestPortWait(t *testing.T) {
	ctx := context.Background()
	start := time.Now()
	c, err := testcontainers.GenericContainer(ctx, testcontainers.GenericContainerRequest{
		ContainerRequest: testcontainers.ContainerRequest{
			Image:        redis,
			ExposedPorts: []string{"6379/tcp"},
			WaitingFor:   wait.ForListeningPort("6379/tcp").WithStartupTimeout(60 * time.Second),
		},
		Started: true,
	})
	if err != nil {
		t.Fatal(err)
	}
	defer func() { _ = c.Terminate(ctx) }()
	took(t, "redis port wait", start)
	ep, err := c.PortEndpoint(ctx, "6379/tcp", "")
	if err != nil {
		t.Fatal(err)
	}
	conn, err := net.DialTimeout("tcp", ep, 5*time.Second)
	if err != nil {
		t.Fatal(err)
	}
	defer conn.Close()
	_ = conn.SetDeadline(time.Now().Add(5 * time.Second))
	fmt.Fprintf(conn, "PING\r\n")
	buf := make([]byte, 7)
	if _, err := io.ReadFull(conn, buf); err != nil || string(buf) != "+PONG\r\n" {
		t.Fatalf("redis said %q, %v", buf, err)
	}
}

func TestHealthWait(t *testing.T) {
	ctx := context.Background()
	start := time.Now()
	c, err := testcontainers.GenericContainer(ctx, testcontainers.GenericContainerRequest{
		ContainerRequest: testcontainers.ContainerRequest{
			Image: alpine,
			Cmd:   []string{"sh", "-c", "sleep 3; touch /tmp/ok; exec sleep 300"},
			ConfigModifier: func(cfg *container.Config) {
				cfg.Healthcheck = &container.HealthConfig{
					Test:     []string{"CMD-SHELL", "test -f /tmp/ok"},
					Interval: 500 * time.Millisecond,
					Timeout:  2 * time.Second,
					Retries:  30,
				}
			},
			WaitingFor: wait.ForHealthCheck().WithStartupTimeout(60 * time.Second),
		},
		Started: true,
	})
	if err != nil {
		t.Fatal(err)
	}
	defer func() { _ = c.Terminate(ctx) }()
	if d := time.Since(start); d < 3*time.Second {
		t.Fatalf("healthy after %v, before the file was made", d)
	}
	took(t, "health wait (healthy from 3 s)", start)
	st, err := c.State(ctx)
	if err != nil || st.Health == nil || st.Health.Status != "healthy" {
		t.Fatalf("health: %+v %v", st, err)
	}
}

func TestPostgresModule(t *testing.T) {
	ctx := context.Background()
	start := time.Now()
	c, err := postgres.Run(ctx, pg,
		postgres.WithDatabase("shop"), postgres.WithUsername("u"), postgres.WithPassword("p"),
		postgres.BasicWaitStrategies())
	if err != nil {
		t.Fatal(err)
	}
	defer func() { _ = c.Terminate(ctx) }()
	took(t, "postgres module up", start)
	dsn, err := c.ConnectionString(ctx, "sslmode=disable")
	if err != nil {
		t.Fatal(err)
	}
	db, err := sql.Open("postgres", dsn)
	if err != nil {
		t.Fatal(err)
	}
	defer db.Close()
	var n int
	if err := db.QueryRowContext(ctx, "select 40 + 2").Scan(&n); err != nil || n != 42 {
		t.Fatalf("query: %d %v", n, err)
	}
	// The module's snapshot and restore: a template database copied and dropped by exec.
	if _, err := db.ExecContext(ctx, "create table t(x int); insert into t values (1)"); err != nil {
		t.Fatal(err)
	}
	db.Close()
	if err := c.Snapshot(ctx); err != nil {
		t.Fatal(err)
	}
	db, _ = sql.Open("postgres", dsn)
	if _, err := db.ExecContext(ctx, "insert into t values (2)"); err != nil {
		t.Fatal(err)
	}
	db.Close()
	if err := c.Restore(ctx); err != nil {
		t.Fatal(err)
	}
	db, _ = sql.Open("postgres", dsn)
	defer db.Close()
	if err := db.QueryRowContext(ctx, "select count(*) from t").Scan(&n); err != nil || n != 1 {
		t.Fatalf("after restore: %d rows, %v", n, err)
	}
}

func TestNetworkAndAlias(t *testing.T) {
	ctx := context.Background()
	nw, err := network.New(ctx)
	if err != nil {
		t.Fatal(err)
	}
	defer func() { _ = nw.Remove(ctx) }()
	srv, err := testcontainers.GenericContainer(ctx, testcontainers.GenericContainerRequest{
		ContainerRequest: testcontainers.ContainerRequest{
			Image:          redis,
			Networks:       []string{nw.Name},
			NetworkAliases: map[string][]string{nw.Name: {"cache"}},
			WaitingFor:     wait.ForLog("Ready to accept connections"),
		},
		Started: true,
	})
	if err != nil {
		t.Fatal(err)
	}
	defer func() { _ = srv.Terminate(ctx) }()
	cli, err := testcontainers.GenericContainer(ctx, testcontainers.GenericContainerRequest{
		ContainerRequest: testcontainers.ContainerRequest{
			Image:    redis,
			Networks: []string{nw.Name},
			Cmd:      []string{"redis-cli", "-h", "cache", "ping"},
			WaitingFor: wait.ForExit().WithExitTimeout(30 * time.Second),
		},
		Started: true,
	})
	if err != nil {
		t.Fatal(err)
	}
	defer func() { _ = cli.Terminate(ctx) }()
	logs, _ := cli.Logs(ctx)
	b, _ := io.ReadAll(logs)
	if !strings.Contains(string(b), "PONG") {
		t.Fatalf("by alias: %q", b)
	}
}
