"""Shared synthetic MCP relay checks for local and two-machine proofs."""


REQUIRED = "This message expects a reply. You must use Gent to reply to this message directly."
OPTIONAL = "This message does not require a reply. If you reply, you must use Gent to reply to this message directly."


def assert_reply_hint(raw, action, *, optional=False):
    block = raw["content"][1]
    lead = OPTIONAL if optional else REQUIRED
    expected = f"{lead} {action} Put your answer in the Gent tool call. A reply in this chat alone is insufficient."
    assert block["type"] == "text" and block["text"].startswith(expected), action


def exercise_turns(intermediary, target, attachment_id, files, wait_for, restart):
    first = {"attachment_id": attachment_id, "request_id": intermediary.request_id(),
             "text": "  preserve this relay turn exactly\n", "files": files}
    sent = intermediary.call("gent_relay_send_non_blocking", first)[0]
    first_id = sent["turn_id"]
    second_id = intermediary.call("gent_relay_send_non_blocking", {
        "attachment_id": attachment_id, "request_id": intermediary.request_id(),
        "text": "a separate follow-up turn", "files": []})[0]["turn_id"]
    wait_for(lambda: (target.call("gent_relay_next")[0] or {}).get("request", {}).get("id") == first_id)
    next_turn, raw = target.call("gent_relay_next")
    assert next_turn["request"]["text"] == first["text"]
    assert next_turn["request"]["files"] == files
    hint = f"Call gent_relay_respond with turn_id {first_id} and outcome complete."
    assert_reply_hint(raw, hint)
    assert any(part["type"] == "image" and part["data"] == files[0]["data_base64"] for part in raw["content"])
    inbox, raw = target.call("gent_inbox")
    assert [m["id"] for m in inbox] == [first_id]
    assert_reply_hint(raw, hint)
    target.call("gent_ack", {"message_id": first_id})
    target.call("gent_reply", {"message_id": first_id, "request_id": target.request_id(), "text": "cannot bypass relay state"}, error=True)
    progress = {"turn_id": first_id, "request_id": target.request_id(),
                "text": "  progress with exact image\n", "files": files, "outcome": "progress"}
    target.call("gent_relay_respond", progress)

    def status(turn):
        return intermediary.call("gent_relay_turn_status", {"turn_id": turn})[0]

    wait_for(lambda: len(status(first_id)["responses"]) == 1)
    restart()
    assert status(first_id)["state"] == "pending"
    assert target.call("gent_relay_next")[0]["request"]["id"] == first_id
    assert intermediary.call("gent_relay_send_non_blocking", first)[0]["duplicate"] is True
    history = intermediary.call("gent_relay_turns")[0]["turns"]
    assert [turn["turn_id"] for turn in history] == [first_id, second_id]
    assert all(turn["relay"]["attachment_id"] == attachment_id for turn in history)
    target.call("gent_relay_respond", dict(progress, turn_id=second_id, request_id=target.request_id()), error=True)
    cancel = {"turn_id": first_id, "request_id": intermediary.request_id()}
    intermediary.call("gent_relay_cancel", cancel)
    assert status(first_id)["state"] == "pending"
    wait_for(lambda: target.call("gent_relay_next")[0]["cancel_requested"])
    for tool in ("gent_inbox", "gent_relay_next"):
        _, raw = target.call(tool)
        assert_reply_hint(raw, f"After handling the cancellation, call gent_relay_respond with turn_id {first_id} and outcome cancelled.")
    target.call("gent_relay_respond", {"turn_id": first_id, "request_id": target.request_id(),
                                      "text": "cancellation handled\n", "outcome": "cancelled"})
    wait_for(lambda: status(first_id)["state"] == "completed")
    received, raw = intermediary.call("gent_inbox")
    assert [(m["relay"]["kind"], m["text"], m["files"]) for m in received] == [
        ("progress", progress["text"], files), ("cancelled", "cancellation handled\n", [])]
    for index, message in enumerate(received, start=1):
        assert raw["content"][index]["text"] == (
            f"Gent message {message['id']}: Present this relay response verbatim to the user with its attachments.")
    assert status(first_id)["responses"][-1]["relay"]["kind"] == "cancelled"
    assert intermediary.call("gent_relay_cancel", cancel)[0]["duplicate"] is True
    for response in status(first_id)["responses"]:
        intermediary.call("gent_ack", {"message_id": response["id"]})
    assert target.call("gent_relay_next")[0]["request"]["id"] == second_id
    target.call("gent_ack", {"message_id": second_id})
    final = {"turn_id": second_id, "request_id": target.request_id(),
             "text": "final with image", "files": files, "outcome": "complete"}
    target.call("gent_relay_respond", final)
    assert target.call("gent_relay_respond", final)[0]["duplicate"] is True
    wait_for(lambda: status(second_id)["state"] == "completed")
    value, raw = intermediary.call("gent_relay_turn_status", {"turn_id": second_id})
    assert len(value["responses"]) == 1 and value["responses"][0]["files"] == files
    assert any(part["type"] == "image" and part["data"] == files[0]["data_base64"] for part in raw["content"])
    intermediary.call("gent_ack", {"message_id": value["responses"][0]["id"]})
    assert target.call("gent_relay_next")[0] is None
    assert intermediary.call("gent_inbox")[0] == []
    assert target.call("gent_inbox")[0] == []
