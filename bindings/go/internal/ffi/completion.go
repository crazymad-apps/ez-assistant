package ffi

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
)

func Complete(ctx context.Context, request any, emit func(string) error, activity func(ModelActivity) error) (json.RawMessage, error) {
	if err := ctx.Err(); err != nil {
		return nil, err
	}
	turn, err := start(request, true)
	if err != nil {
		return nil, err
	}
	defer turn.watch(ctx)()
	var response any
	for {
		f, err := turn.Next(response)
		if ctx.Err() != nil {
			return nil, ctx.Err()
		}
		if err != nil {
			return nil, err
		}
		switch f.Op {
		case "activity":
			if activity != nil {
				if err := activity(f.Activity); err != nil {
					return nil, err
				}
			}
			response = true
		case "text":
			if emit != nil {
				if err := emit(f.Delta); err != nil {
					return nil, err
				}
			}
			response = true
		case "done":
			return f.Message, nil
		case "error":
			return nil, errors.New(f.Error)
		default:
			return nil, fmt.Errorf("unknown model operation %q", f.Op)
		}
	}
}

func (t *Turn) watch(ctx context.Context) func() {
	// A cancel may run while Next is blocked in HTTP. Join it before freeing the handle.
	finished := make(chan struct{})
	stop := context.AfterFunc(ctx, func() { t.cancel(); close(finished) })
	return func() {
		if !stop() {
			<-finished
		}
		t.Close()
	}
}
