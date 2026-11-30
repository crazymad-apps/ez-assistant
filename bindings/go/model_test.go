package agentsdk

import (
	"context"
	"encoding/json"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"slices"
	"testing"
)

func TestNativeResponsesToolLoop(t *testing.T) {
	if os.Getenv("EZ_AGENT_SDK_LIB") == "" {
		t.Skip("set EZ_AGENT_SDK_LIB to exercise the native library")
	}
	fixture := func(name string) []byte {
		b, err := os.ReadFile(filepath.Join("..", "..", "crates", "agent-openai-compatible", "fixtures", "responses", "openai", name+".sse"))
		if err != nil {
			t.Fatal(err)
		}
		return b
	}
	calls, text := fixture("function_calls"), fixture("text")
	upstream := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.URL.Path != "/v1/responses" || r.Method != "POST" || r.Header.Get("Authorization") != "" {
			t.Error("wrong route or unexpected authorization")
		}
		var body struct {
			Input []struct {
				Type   string
				CallID string `json:"call_id"`
			}
			Tools []struct{ Type, Name string }
		}
		if err := json.NewDecoder(r.Body).Decode(&body); err != nil {
			t.Error(err)
			return
		}
		w.Header().Set("Content-Type", "text/event-stream")
		if len(body.Tools) > 0 {
			if body.Tools[0].Name != "lookup" || body.Tools[0].Type != "function" {
				t.Error("invalid Responses tool definition")
			}
			w.Write(calls)
			return
		}
		var outputs []string
		for _, item := range body.Input {
			if item.Type == "function_call_output" {
				outputs = append(outputs, item.CallID)
			}
		}
		if !slices.Equal(outputs, []string{"call_1", "call_2"}) {
			t.Errorf("tool outputs %v", outputs)
		}
		w.Write(text)
	}))
	defer upstream.Close()
	tool := ToolDefinition{Type: "function"}
	tool.Function.Name = "lookup"
	tool.Function.Parameters = map[string]any{"type": "object", "properties": map[string]any{"city": map[string]any{"type": "string"}}}
	req := Request{Connection: &ModelConfig{BaseURL: upstream.URL + "/v1", Provider: "openai", Protocol: Responses, Model: "gpt-test"}, Messages: []Message{{Role: "system", Content: "Answer."}, {Role: "user", Content: "Look up both cities."}}, Tools: []ToolDefinition{tool}, MaxSteps: 2}
	var deltas, cities []string
	var activity []ModelActivity
	out, err := Run(context.Background(), req, Callbacks{
		Activity: func(step ModelActivity) error { activity = append(activity, step); return nil },
		Execute: func(_ context.Context, c ToolCall, _ []ToolCall) (json.RawMessage, error) {
			var args struct{ City string }
			if err := json.Unmarshal([]byte(c.Function.Arguments), &args); err != nil {
				return nil, err
			}
			cities = append(cities, args.City)
			return json.RawMessage(`{"ok":true}`), nil
		},
		AfterTools: func([]ToolCall, []Message) NextStep { return NextStep{} },
		Text:       func(text string) error { deltas = append(deltas, text); return nil },
	})
	if err != nil {
		t.Fatal(err)
	}
	wantActivity := []ModelActivity{{Kind: "thinking"}, {Kind: "tool_call", Tool: "lookup"}, {Kind: "tool_call", Tool: "lookup"}, {Kind: "thinking"}, {Kind: "writing"}}
	if !slices.Equal(activity, wantActivity) {
		t.Fatalf("activity %v, want %v", activity, wantActivity)
	}
	if len(out) != 4 || len(out[0].SDKState) == 0 || out[3].Content != "Hello from Responses" || !slices.Equal(deltas, []string{"Hello", " from Responses"}) || !slices.Equal(cities, []string{"Tokyo", "Paris"}) {
		t.Fatalf("invalid history or callbacks: %d, %v, %v", len(out), deltas, cities)
	}
}
