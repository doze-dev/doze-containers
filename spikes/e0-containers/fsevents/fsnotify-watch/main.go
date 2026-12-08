// A watcher as Go tools set one (air, reflex, CompileDaemon): fsnotify, a watch on every folder, and one added for
// each folder created. Prints `<kind> <path relative to the folder>`: create, delete, modify, from.
package main

import (
	"fmt"
	"io/fs"
	"os"
	"path/filepath"
	"strings"

	"github.com/fsnotify/fsnotify"
)

func addTree(w *fsnotify.Watcher, root string) {
	_ = filepath.WalkDir(root, func(p string, d fs.DirEntry, err error) error {
		if err == nil && d.IsDir() {
			_ = w.Add(p)
		}
		return nil
	})
}

func main() {
	root := "/w"
	if len(os.Args) > 1 {
		root = os.Args[1]
	}
	w, err := fsnotify.NewWatcher()
	if err != nil {
		panic(err)
	}
	addTree(w, root)
	fmt.Println("watching")
	for {
		select {
		case e := <-w.Events:
			rel := strings.TrimPrefix(strings.TrimPrefix(e.Name, root), "/")
			switch {
			case e.Has(fsnotify.Create):
				fmt.Println("create", rel)
				if st, err := os.Stat(e.Name); err == nil && st.IsDir() {
					addTree(w, e.Name)
				}
			case e.Has(fsnotify.Remove):
				fmt.Println("delete", rel)
			case e.Has(fsnotify.Rename):
				fmt.Println("from", rel)
			case e.Has(fsnotify.Write):
				fmt.Println("modify", rel)
			}
		case err := <-w.Errors:
			fmt.Fprintln(os.Stderr, err)
		}
	}
}
