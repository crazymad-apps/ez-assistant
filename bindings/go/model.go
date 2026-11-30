package agentsdk

import (
	"context"
	"encoding/json"

	"github.com/crazymad-apps/ez-assistant/bindings/go/internal/ffi"
)

type ModelProtocol string

const (
	ChatCompletions ModelProtocol = "openai_chat_completions"
	Responses       ModelProtocol = "openai_responses"
)

// ModelConfig selects a native service. Provider controls the dialect independently
// of the endpoint. Go never builds a provider HTTP request or decodes SSE.
type ModelConfig struct {
	Protocol              ModelProtocol `json:"protocol"`
	Provider              string        `json:"provider"`
	BaseURL               string        `json:"base_url"`
	Model                 string        `json:"model"`
	APIKey                string        `json:"api_key,omitempty"`
	Reasoning             bool          `json:"reasoning,omitempty"`
	CompatibleChatStream  bool          `json:"compatible_chat_stream,omitempty"`
	ConversationRoutingID string        `json:"conversation_routing_id,omitempty"`
}

// ModelActivity contains only the phase (thinking, writing, tool_call) and optional tool name.
type ModelActivity = ffi.ModelActivity

type ModelObserver struct {
	Text     func(string) error
	Activity func(ModelActivity) error
}

// Complete runs one model turn without executing its tools.
func (c ModelConfig) Complete(ctx context.Context, messages []Message, tools []ToolDefinition, emit func(string) error) (Message, error) {
	return c.CompleteWithObserver(ctx, messages, tools, ModelObserver{Text: emit})
}

// CompleteWithObserver also reports phase transitions for a standalone model call.
func (c ModelConfig) CompleteWithObserver(ctx context.Context, messages []Message, tools []ToolDefinition, observer ModelObserver) (Message, error) {
	request := struct {
		Config         ModelConfig      `json:"config"`
		Messages       []Message        `json:"messages"`
		Tools          []ToolDefinition `json:"tools,omitempty"`
		StreamActivity bool             `json:"stream_activity"`
		StreamText     bool             `json:"stream_text"`
	}{c, messages, tools, observer.Activity != nil, observer.Text != nil}
	raw, err := ffi.Complete(ctx, request, observer.Text, observer.Activity)
	if err != nil {
		return Message{}, err
	}
	var reply Message
	err = json.Unmarshal(raw, &reply)
	return reply, err
}
