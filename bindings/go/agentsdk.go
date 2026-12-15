// Package agentsdk runs Rust agent-sdk executions in-process with native model services and Go tool callbacks.
package agentsdk

import (
	"context"
	"encoding/json"
	"errors"
	"slices"

	"github.com/crazymad-apps/ez-assistant/bindings/go/internal/ffi"
)

// Message retains the provider's original argument strings and reasoning for history replay.
type Message struct {
	// SDKState retains canonical parts and opaque provider state for lossless replay.
	SDKState   json.RawMessage `json:"sdk_state,omitempty"`
	Role       string          `json:"role"`
	Content    string          `json:"content"`
	ToolCalls  []ToolCall      `json:"tool_calls,omitempty"`
	ToolCallID string          `json:"tool_call_id,omitempty"`
	Reasoning  *string         `json:"reasoning_content,omitempty"`
}

type ToolCall struct {
	ID       string       `json:"id"`
	Type     string       `json:"type"`
	Function FunctionCall `json:"function"`
}

type FunctionCall struct {
	Name      string `json:"name"`
	Arguments string `json:"arguments"`
}

type ToolDefinition struct {
	Type     string `json:"type"`
	Function struct {
		Name        string         `json:"name"`
		Description string         `json:"description"`
		Parameters  map[string]any `json:"parameters"`
	} `json:"function"`
}

// Request starts at the final user message. Previous messages are replayed to Complete.
type Request struct {
	// Connection selects the native provider. Model identifies a custom Complete callback.
	Connection *ModelConfig
	Model      string
	Messages   []Message
	Tools      []ToolDefinition
	// Zero leaves the corresponding execution budget unlimited.
	MaxSteps, MaxToolCalls uint32
}

// NextStep selects the tools offered on the next model call, or ends a settled turn.
type NextStep struct {
	Tools  []ToolDefinition
	Finish bool
}

type Callbacks struct {
	// Activity reports native model phases and tool requests without their contents.
	Activity func(ModelActivity) error
	// Text receives visible deltas from the native model, in order.
	Text func(string) error
	// Complete handles one model request, including any streaming to the host UI.
	Complete func(context.Context, []Message, []ToolDefinition) (Message, error)
	// Execute handles one allowed call. The batch contains the calls in provider order.
	Execute func(context.Context, ToolCall, []ToolCall) (json.RawMessage, error)
	// AfterTools runs once after the complete ordered batch is recorded. By default
	// the loop continues with the same tools. Next-step tools must be initially registered.
	AfterTools func([]ToolCall, []Message) NextStep
	// ToolFailure can supply a domain-specific result for rejected or malformed calls.
	ToolFailure func(ToolCall, string) json.RawMessage
}

// Load optionally selects a library before the first Run. An empty path uses
// EZ_AGENT_SDK_LIB or the platform library beside the executable.
func Load(path string) error { return ffi.Load(path) }

// LibraryName returns the shared library filename for this operating system.
func LibraryName() string { return ffi.LibraryName() }

// Run returns the assistant and tool messages produced by this turn in conversation
// order. A failed or cancelled execution returns no history to commit. Callbacks
// run serially, must respect ctx, and treat all input slices as read-only.
func Run(ctx context.Context, req Request, callbacks Callbacks) ([]Message, error) {
	if len(req.Messages) < 2 || req.Messages[0].Role != "system" || req.Messages[len(req.Messages)-1].Role != "user" {
		return nil, errors.New("agent turn needs a system prompt and a final user message")
	}
	if req.Connection != nil {
		if callbacks.Complete != nil {
			return nil, errors.New("choose one model connection or Complete callback")
		}
		if req.Model != "" && req.Model != req.Connection.Model {
			return nil, errors.New("conflicting model names")
		}
		req.Model = req.Connection.Model
	}
	if (callbacks.Complete == nil && req.Connection == nil) || (len(req.Tools) > 0 && callbacks.Execute == nil) {
		return nil, errors.New("missing model or tool callback")
	}
	names := make([]string, 0, len(req.Tools))
	for _, t := range req.Tools {
		names = append(names, t.Function.Name)
	}
	state := turnState{callbacks: callbacks, history: slices.Clone(req.Messages), tools: req.Tools}
	opts := ffi.Options{
		Model:    req.Model,
		System:   req.Messages[0].Content,
		Question: req.Messages[len(req.Messages)-1].Content,
		Tools:    names,
		Budget:   ffi.Budget{MaxSteps: req.MaxSteps, MaxToolCalls: req.MaxToolCalls},
	}
	if req.Connection != nil {
		opts.Connection = req.Connection
		opts.StreamText = callbacks.Text != nil
		opts.StreamActivity = callbacks.Activity != nil
	}
	if err := ffi.Run(ctx, opts, &state, callbacks.Activity); err != nil {
		return nil, err
	}
	return slices.Clone(state.history[len(req.Messages):]), nil
}
