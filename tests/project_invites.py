"""Verify that invitation roles and MCP access are confined to the invited project."""
from concurrent.futures import ThreadPoolExecutor

from assistant_smoke import rpc
from smoke import Client


def main():
    owner, viewer, guest = Client(), Client(), Client()
    group = owner.login("owner")["workspaces"][0]
    viewer.login("viewer")
    identity = guest.login("outsider")
    space = f"/api/v1/workspaces/{group['id']}"
    existing = "/api/v1/projects/" + group["projects"][0]["id"]
    project_id = owner.call(space + "/projects", "POST", {"name": "Проверка приглашений", "key": "INVT"}, 201)["id"]
    project = "/api/v1/projects/" + project_id
    guest.call(project, expected=404)
    viewer.call(project + "/invitations", "POST", {"email": identity["email"], "role": "viewer"}, 403)
    owner.call(project + "/invitations", "POST", {"email": identity["email"], "role": "admin"}, 422)

    def invite(role):
        response = owner.call(project + "/invitations", "POST", {
            "email": identity["email"].upper(), "role": role,
        }, 201)
        assert response["expires_hours"] == 48
        return {"token": response["url"].split("#invite=")[1]}

    acceptance = "/api/v1/invitations/accept"
    invite_path = project + "/invitations"
    viewer.call(invite_path, expected=403)
    revoked = invite("member")
    [pending] = owner.call(invite_path)
    assert set(pending) == {"id", "email", "role", "expires_at"}
    assert pending["email"] == identity["email"] and pending["role"] == "member"
    existing_invite = "/invitations/" + pending["id"]
    viewer.call(invite_path + "/" + pending["id"], "DELETE", expected=403)
    owner.call(existing + existing_invite, "DELETE", expected=404)
    owner.call(project + existing_invite, "DELETE", expected=204)
    assert owner.call(invite_path) == []
    guest.call(acceptance, "POST", revoked, 422)
    stale = invite("member")
    old_id = owner.call(invite_path)[0]["id"]
    link = invite("viewer")
    assert owner.call(invite_path)[0]["id"] != old_id
    owner.call(invite_path + "/" + old_id, "DELETE", expected=404)
    guest.call(acceptance, "POST", stale, 422)
    viewer.call(acceptance, "POST", link, 422)
    assert guest.call(acceptance, "POST", link)["project_id"] == project_id
    assert owner.call(invite_path) == []
    guest.call(acceptance, "POST", link, 422)
    assert guest.call(project)["role"] == "viewer"
    visible = guest.call("/api/v1/me")["workspaces"]
    assert [item["id"] for group in visible for item in group["projects"]] == [project_id]
    guest.call(space + "/members", expected=404)
    guest.call(existing + "/tasks", expected=404)
    guest.call(project + "/tasks", "POST", {"title": "Изменение читателем"}, 403)
    owner.call(project + "/invitations", "POST", {"email": identity["email"], "role": "member"}, 409)
    member_path = project + f"/members/{identity['id']}"
    old_mcp = guest.call(project + "/mcp-tokens", "POST", {"label": "Старый доступ"}, 201)["token"]
    rpc(old_mcp, "tools/list")
    owner.call(member_path, "DELETE", expected=204)
    rpc(old_mcp, "tools/list", expected=401)

    member_link = invite("member")
    clients = [Client(), Client()]
    for client in clients:
        client.login("outsider")

    def accept(client):
        try:
            return bool(client.call(acceptance, "POST", member_link))
        except AssertionError as error:
            assert error.args[0][2] == 422, error
            return False

    with ThreadPoolExecutor(max_workers=2) as pool:
        assert sorted(pool.map(accept, clients)) == [False, True]
    assert guest.call(project)["role"] == "member"
    assert all(person["email"] is None for person in guest.call(project + "/members"))
    assert any(person["scope"] == "project" and person["id"] == identity["id"] for person in owner.call(project + "/members"))
    task = guest.call(project + "/tasks", "POST", {
        "title": "Проверить сборку", "description": "Сборка готова к проверке.",
        "assignee_id": identity["id"],
    }, 201)
    rpc(old_mcp, "tools/list", expected=401)
    token = guest.call(project + "/mcp-tokens", "POST", {"label": "Гость"}, 201)["token"]
    rpc(token, "tools/list")
    owner.call(member_path, "DELETE", expected=204)
    assert owner.call(project + "/tasks/" + task["id"])["assignee_id"] is None
    guest.call(project, expected=404)
    rpc(token, "tools/list", expected=401)
    print("PASS  project-scoped invitation list, pre-acceptance revocation, replacement and concurrent single use")


if __name__ == "__main__":
    main()
