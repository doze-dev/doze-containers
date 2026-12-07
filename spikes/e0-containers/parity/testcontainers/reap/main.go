// reap: starts a container and a network with Testcontainers and exits without removing either, as a test
// process that is killed does; Ryuk is to remove them. Prints the session id.
package main

import (
	"context"
	"fmt"
	"os"

	"github.com/testcontainers/testcontainers-go"
	"github.com/testcontainers/testcontainers-go/network"
)

func main() {
	ctx := context.Background()
	nw, err := network.New(ctx)
	if err != nil {
		fmt.Fprintln(os.Stderr, err)
		os.Exit(1)
	}
	c, err := testcontainers.GenericContainer(ctx, testcontainers.GenericContainerRequest{
		ContainerRequest: testcontainers.ContainerRequest{
			Image:    "public.ecr.aws/docker/library/alpine:3.20",
			Cmd:      []string{"sleep", "3600"},
			Networks: []string{nw.Name},
		},
		Started: true,
	})
	if err != nil {
		fmt.Fprintln(os.Stderr, err)
		os.Exit(1)
	}
	fmt.Println(testcontainers.SessionID(), c.GetContainerID(), nw.Name)
	os.Exit(0)
}
