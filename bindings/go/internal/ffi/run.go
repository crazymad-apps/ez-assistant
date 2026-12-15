package ffi

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
)

type ModelReply struct {
	Content string `json:"content"`
	Calls   []Call `json:"tool_calls,omitempty"`
}

type Call struct {
	ID        string `json:"id"`
	Name      string `json:"name"`
	Arguments string `json:"arguments"`
}

type Host interface {
	Input([]string) (any, error)
	Assistant(json.RawMessage) error
	Text(string) error
	Model(context.Context, []string) (ModelReply, error)
	Tool(context.Context, string, string) (json.RawMessage, error)
	Settle([]Result) (bool, error)
}

func Run(ctx context.Context, options Options, host Host, activity func(ModelActivity) error) error {
	if err := ctx.Err(); err != nil {
		return err
	}
	turn, err := start(options, false)
	if err != nil {
		return err
	}
	defer turn.watch(ctx)()

	var response any
	for {
		f, err := turn.Next(response)
		if ctx.Err() != nil {
			return ctx.Err()
		}
		if err != nil {
			return err
		}
		switch f.Op {
		case "activity":
			response = true
			if activity != nil {
				err = activity(f.Activity)
			}
		case "model_input":
			response, err = host.Input(f.Tools)
		case "assistant":
			response, err = true, host.Assistant(f.Message)
		case "text":
			response, err = true, host.Text(f.Delta)
		case "model":
			response, err = host.Model(ctx, f.Tools)
		case "tool":
			response, err = host.Tool(ctx, f.ID, f.Name)
		case "settle":
			response, err = host.Settle(f.Results)
		case "done":
			return nil
		case "error":
			if f.Error != "" {
				return errors.New(f.Error)
			}
			return errors.New("Agent SDK execution failed")
		default:
			return fmt.Errorf("unknown Agent SDK operation %q", f.Op)
		}
		if err != nil {
			return err
		}
	}
}
