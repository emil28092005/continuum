"""Verify drafts from the normal chat endpoints against a local DeepSeek fixture."""
from smoke import Client, wait_for


def main():
    owner, teammate, viewer = Client(), Client(), Client()
    workspace = owner.login("owner")["workspaces"][0]
    teammate.login("member")
    viewer.login("viewer")
    project = next(project for project in workspace["projects"] if project["key"] == "PLT")
    route = "/api/v1/projects/" + project["id"]
    chat = route + "/assistant"
    viewer_info = viewer.call(chat + "/capabilities")["text"]
    assert "С вашей ролью доступны чтение" in viewer_info and "Доступ к нему и к инструментам MCP — на чтение" in viewer_info
    assert "черновик" in owner.call(chat + "/capabilities")["text"]
    original = "После загрузки сохранения диалог начинается заново."
    viewer.call(chat + "/drafts", "POST", {"message": original}, 403)
    tasks_before = len(owner.call(route + "/tasks"))
    manual = owner.call(chat + "/drafts", "POST", {"message": original}, 201)["id"]
    [turn] = owner.call(chat + "/turns")
    assert turn["id"] == manual and turn["draft"]["description"] == original
    assert not turn["draft"]["steps"] and not turn["draft"]["acceptance"]
    assert teammate.call(chat + "/turns") == []
    assert len(owner.call(route + "/tasks")) == tasks_before
    fields = dict(turn["draft"], title="Продолжение диалога после загрузки")
    manual_save = {"fields": fields, "revision": 0}
    endpoint = chat + "/drafts/" + manual
    teammate.call(endpoint + "/task", "POST", manual_save, 404)
    owner.call(endpoint + "/clarify", "POST", {**manual_save, "reply": "Из меню"}, 409)
    manual_task = owner.call(endpoint + "/task", "POST", manual_save, 201)
    assert owner.call(endpoint + "/task", "POST", manual_save)["id"] == manual_task["id"]
    assert len(owner.call(route + "/tasks")) == tasks_before + 1

    owner.call(route + "/settings", "PATCH", {"ai_enabled": True}, 204)
    draft = owner.call(chat + "/drafts", "POST", {"message": original}, 202)["id"]

    def finished(turn_id, revision=None):
        def ready(turns):
            return any(turn["id"] == turn_id and turn["status"] in ("failed", "succeeded")
                       and (revision is None or turn["revision"] == revision) for turn in turns)
        turn = next(turn for turn in wait_for(owner, chat + "/turns", ready, duration=35) if turn["id"] == turn_id)
        assert turn["status"] == "succeeded", turn["last_error"]
        return turn

    first = finished(draft, 0)
    assert first["draft"]["question"] == "Как воспроизвести сбой?"
    assert len(owner.call(route + "/tasks")) == tasks_before + 1
    endpoint = chat + "/drafts/" + draft
    reply = "Сохраниться во время диалога, выйти в меню и загрузиться."
    owner.call(endpoint + "/clarify", "POST", {"fields": first["draft"], "revision": 0, "reply": reply}, 202)
    updated = finished(draft, 1)
    assert updated["draft"]["steps"] == reply and updated["draft"]["question"] is None
    owner.call(endpoint + "/task", "POST", {"fields": first["draft"], "revision": 0}, 409)
    actual = owner.call(endpoint + "/task", "POST", {"fields": updated["draft"], "revision": 1}, 201)
    assert reply in actual["description"] and actual["acceptance"] == updated["draft"]["acceptance"]
    assert len(owner.call(route + "/tasks")) == tasks_before + 2
    ask = owner.call(chat + "/turns", "POST", {"question": "Какие у тебя возможности?"}, 202)
    response = finished(ask["id"])
    assert response["citations"][0]["kind"] == "assistant_capabilities"
    assert "Continuum" in response["answer"]
    doc = owner.call(route + "/artifacts", "POST", {"title": "Сохранение диалога", "content": original}, 201)
    latest = owner.call(chat + "/turns", "POST", {"question": "Объясни последние изменения"}, 202)
    recent = finished(latest["id"])
    assert recent["citations"][0]["kind"] == "document_change" and doc["id"] in recent["citations"][0]["href"]
    print("PASS  private editable drafts, AI clarification, explicit idempotent save and role-aware replies")


if __name__ == "__main__":
    main()
