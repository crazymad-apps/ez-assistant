package agentsdk

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"slices"

	"github.com/crazymad-apps/ez-assistant/bindings/go/internal/ffi"
)

type turnState struct {
	callbacks Callbacks
	history   []Message
	tools     []ToolDefinition
	reply     Message
}

func (s *turnState) Model(ctx context.Context, names []string) (ffi.ModelReply, error) {
	if err := s.checkTools(names); err != nil {
		return ffi.ModelReply{}, err
	}
	reply, err := s.callbacks.Complete(ctx, s.history, s.tools)
	if err != nil {
		return ffi.ModelReply{}, err
	}
	s.history = append(s.history, reply)
	s.reply = reply
	out := ffi.ModelReply{Content: reply.Content}
	for _, call := range reply.ToolCalls {
		out.Calls = append(out.Calls, ffi.Call{ID: call.ID, Name: call.Function.Name, Arguments: call.Function.Arguments})
	}
	return out, nil
}

func (s *turnState) failed(call ToolCall, reason string) json.RawMessage {
	if s.callbacks.ToolFailure != nil {
		return s.callbacks.ToolFailure(call, reason)
	}
	data, _ := json.Marshal(map[string]string{"error": reason})
	return data
}

func (s *turnState) Tool(ctx context.Context, id, name string) (json.RawMessage, error) {
	for _, call := range s.reply.ToolCalls {
		if call.ID != id || call.Function.Name != name {
			continue
		}
		if !slices.ContainsFunc(s.tools, func(t ToolDefinition) bool { return t.Function.Name == name }) {
			return s.failed(call, "tool unavailable for this step"), nil
		}
		return s.callbacks.Execute(ctx, call, s.reply.ToolCalls)
	}
	return nil, errors.New("SDK tool call does not match the model reply")
}

func (s *turnState) Settle(results []ffi.Result) (bool, error) {
	calls := s.reply.ToolCalls
	if len(results) != len(calls) {
		return false, errors.New("incomplete SDK tool batch")
	}
	batch := make([]Message, 0, len(calls))
	for i, result := range results {
		if result.ID != calls[i].ID {
			return false, errors.New("out-of-order SDK tool result")
		}
		value := result.Value
		if result.Error != "" {
			value = s.failed(calls[i], result.Error)
		}
		if !json.Valid(value) {
			return false, errors.New("invalid JSON tool result")
		}
		batch = append(batch, Message{Role: "tool", ToolCallID: result.ID, Content: string(value)})
	}
	s.history = append(s.history, batch...)
	if s.callbacks.AfterTools == nil {
		return false, nil
	}
	next := s.callbacks.AfterTools(calls, batch)
	if !next.Finish {
		s.tools = next.Tools
	}
	return next.Finish, nil
}

func (s *turnState) checkTools(names []string) error {
	for _, t := range s.tools {
		if !slices.Contains(names, t.Function.Name) {
			return fmt.Errorf("tool %q is unavailable", t.Function.Name)
		}
	}
	return nil
}

func (s *turnState) Input(names []string) (any, error) {
	if err := s.checkTools(names); err != nil {
		return nil, err
	}
	return struct {
		Messages []Message        `json:"messages"`
		Tools    []ToolDefinition `json:"tools,omitempty"`
	}{s.history, s.tools}, nil
}
func (s *turnState) Assistant(data json.RawMessage) error {
	var msg Message
	if err := json.Unmarshal(data, &msg); err != nil {
		return err
	}
	s.reply = msg
	s.history = append(s.history, msg)
	return nil
}
func (s *turnState) Text(delta string) error { return s.callbacks.Text(delta) }
