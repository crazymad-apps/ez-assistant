// Package ffi loads the in-process Rust SDK and drives one handle per conversation turn.
package ffi

/*
#cgo linux LDFLAGS: -ldl
#include <stdlib.h>
#include "loader.h"
*/
import "C"

import (
	"encoding/json"
	"errors"
	"fmt"
	"os"
	"path/filepath"
	"runtime"
	"sync"
	"unsafe"
)

func LibraryName() string {
	switch runtime.GOOS {
	case "darwin":
		return "libez_agent.dylib"
	case "windows":
		return "ez_agent.dll"
	default:
		return "libez_agent.so"
	}
}

var library struct {
	sync.Mutex
	path string
}

func Load(path string) error {
	library.Lock()
	defer library.Unlock()
	if path == "" {
		if library.path != "" {
			return nil
		}
		path = os.Getenv("EZ_AGENT_SDK_LIB")
	}
	if path == "" {
		exe, err := os.Executable()
		if err != nil {
			return err
		}
		path = filepath.Join(filepath.Dir(exe), LibraryName())
	}
	path, err := filepath.Abs(path)
	if err != nil {
		return err
	}
	if library.path != "" {
		if library.path == path {
			return nil
		}
		return fmt.Errorf("Agent SDK already loaded from %s", library.path)
	}
	name := C.CString(path)
	defer C.free(unsafe.Pointer(name))
	if C.ez_load(name) == 0 {
		return fmt.Errorf("无法加载 Agent 动态库 %s，请构建与当前平台匹配的库并检查 v1 接口", path)
	}
	library.path = path
	return nil
}

type Budget struct {
	MaxSteps     uint32 `json:"max_steps,omitempty"`
	MaxToolCalls uint32 `json:"max_tool_calls,omitempty"`
}
type Options struct {
	Connection     any      `json:"connection,omitempty"`
	StreamActivity bool     `json:"stream_activity,omitempty"`
	StreamText     bool     `json:"stream_text,omitempty"`
	Budget         Budget   `json:"budget"`
	Model          string   `json:"model"`
	System         string   `json:"system"`
	Question       string   `json:"question"`
	Tools          []string `json:"tools"`
}

type Result struct {
	Error string          `json:"error"`
	ID    string          `json:"id"`
	Value json.RawMessage `json:"value"`
}

type ModelActivity struct {
	Kind string `json:"kind"`
	Tool string `json:"tool,omitempty"`
}

type frame struct {
	Activity ModelActivity   `json:"activity"`
	Delta    string          `json:"delta"`
	Message  json.RawMessage `json:"message"`
	Error    string          `json:"error"`
	Op       string          `json:"op"`
	Tools    []string        `json:"tools"`
	ID       string          `json:"id"`
	Name     string          `json:"name"`
	Results  []Result        `json:"results"`
}

type Turn struct{ ptr unsafe.Pointer }

func start(options any, completion bool) (*Turn, error) {
	if err := Load(""); err != nil {
		return nil, err
	}
	data, err := json.Marshal(options)
	if err != nil {
		return nil, err
	}
	input := C.CString(string(data))
	defer C.free(unsafe.Pointer(input))
	var p unsafe.Pointer
	if completion {
		p = C.ez_complete(input)
	} else {
		p = C.ez_start(input)
	}
	if p == nil {
		return nil, errors.New("invalid SDK request or native runtime unavailable; check protocol, provider and message types")
	}
	return &Turn{ptr: p}, nil
}

func (t *Turn) Next(reply any) (frame, error) {
	var input *C.char
	if reply != nil {
		b, err := json.Marshal(reply)
		if err != nil {
			return frame{}, err
		}
		input = C.CString(string(b))
		defer C.free(unsafe.Pointer(input))
	}
	result := C.ez_next(t.ptr, input)
	if result == nil {
		return frame{}, errors.New("SDK closed the turn unexpectedly")
	}
	defer C.ez_release(result)
	var f frame
	err := json.Unmarshal([]byte(C.GoString(result)), &f)
	return f, err
}

func (t *Turn) cancel() { C.ez_cancel(t.ptr) }

func (t *Turn) Close() {
	C.ez_close(t.ptr)
	t.ptr = nil
}
