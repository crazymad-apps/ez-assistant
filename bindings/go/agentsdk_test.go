package agentsdk

import (
	"encoding/json"
	"testing"

	"github.com/crazymad-apps/ez-assistant/bindings/go/internal/ffi"
)

// The host may commit the returned conversation directly. A corrupt second
// result must never expose even the first result or invoke its delivery policy.
func TestSettleRejectsPartialBatch(t *testing.T) {
	s := turnState{reply: Message{ToolCalls: []ToolCall{{ID: "a"}, {ID: "b"}}},
		callbacks: Callbacks{AfterTools: func([]ToolCall, []Message) NextStep {
			t.Fatal("after-tools callback ran for corrupt batch")
			return NextStep{}
		}}}
	_, err := s.Settle([]ffi.Result{{ID: "a", Value: json.RawMessage("true")}, {ID: "wrong", Value: json.RawMessage("false")}})
	if err == nil || len(s.history) != 0 {
		t.Fatalf("corrupt batch committed: history=%v err=%v", s.history, err)
	}
}

func TestSettleDistinguishesJSONNullFromToolFailure(t *testing.T) {
	s := turnState{reply: Message{ToolCalls: []ToolCall{{ID: "a"}, {ID: "b"}}}}
	_, err := s.Settle([]ffi.Result{{ID: "a", Value: json.RawMessage("null")}, {ID: "b", Error: "unknown tool"}})
	if err != nil {
		t.Fatal(err)
	}
	if len(s.history) != 2 || s.history[0].Content != "null" || s.history[1].Content != `{"error":"unknown tool"}` {
		t.Fatalf("unexpected tool messages: %#v", s.history)
	}
}
