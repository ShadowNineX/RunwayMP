package main

import (
	"fmt"
	"os"
)

func main() {
	if err := newRootCommand(runServer).Execute(); err != nil {
		fmt.Fprintln(os.Stderr, "Error:", err)
		os.Exit(1)
	}
}

func runServer(config ServerConfig) error {
	if config.Role == "master" {
		return runMaster(config)
	}
	if config.Role == "worker" {
		return runWorker(config)
	}
	state := newServerState(config.rules())
	enetServer, err := newENetServer(config, state)
	if err != nil {
		return err
	}
	defer enetServer.Close()
	enetServer.Start()

	return runHTTPServer(config, state)
}
