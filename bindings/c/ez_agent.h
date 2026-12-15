#pragma once

#ifdef __cplusplus
extern "C" {
#endif

// Handles are independent. Advance and close each handle from one caller at a time.
typedef struct EzAgentTurn EzAgentTurn;

// Options: model, system, question, tools (array of names), optional budget
// (max_steps and max_tool_calls). A missing limit is unlimited.
EzAgentTurn *ez_agent_v1_start(const char *options_json);
// Single model call. Input has config, messages, optional tools, and stream_text.
// Set stream_activity on either native entry to receive phase and tool-name frames.
// Acknowledge text and activity frames with true, then read the terminal message or error.
EzAgentTurn *ez_agent_v1_complete(const char *request_json);
// Thread-safe during next. Join the canceling caller before closing the handle.
void ez_agent_v1_cancel(const EzAgentTurn *turn);
// Pass NULL initially, then JSON answering the previous model, tool or settle request.
// Ownership of every returned JSON string passes to the caller. NULL means ABI error.
char *ez_agent_v1_next(EzAgentTurn *turn, const char *response_json);
void ez_agent_v1_string_free(char *response_json);
// Closing during a host request cancels the suspended SDK execution.
void ez_agent_v1_close(EzAgentTurn *turn);

#ifdef __cplusplus
}
#endif
