"""Run against a fresh Continuum demo app and worker with a shared PostgreSQL database."""
import http.cookiejar
import json
import os
import time
import urllib.error
import urllib.request

ORIGIN = os.getenv("CONTINUUM_TEST_ORIGIN", "http://127.0.0.1:8080")


class Client:
    def __init__(self):
        self.opener = urllib.request.build_opener(
            urllib.request.ProxyHandler({}),
            urllib.request.HTTPCookieProcessor(http.cookiejar.CookieJar()),
        )
        self.csrf = ""

    def call(self, path, method="GET", body=None, expected=200, *, origin=None, csrf=None, raw=False):
        headers = {"Accept": "application/json", "Origin": ORIGIN if origin is None else origin}
        headers["X-CSRF-Token"] = self.csrf if csrf is None else csrf
        data = None
        if body is not None:
            data = json.dumps(body).encode()
            headers["Content-Type"] = "application/json"
        request = urllib.request.Request(ORIGIN + path, data=data, method=method, headers=headers)
        try:
            response = self.opener.open(request, timeout=8)
        except urllib.error.HTTPError as error:
            response = error
        with response:
            result = response.read()
            assert response.status == expected, (method, path, response.status, expected, result[:280])
            return (response.headers, result) if raw else (json.loads(result) if result else None)

    def login(self, account):
        self.call("/auth/demo", "POST", {"account": account}, 204)
        result = self.call("/api/v1/me")
        self.csrf = result["csrf"]
        return result


def wait_for(client, path, condition, duration=12):
    until = time.monotonic() + duration
    while time.monotonic() < until:
        result = client.call(path)
        if condition(result):
            return result
        time.sleep(0.25)
    raise AssertionError(f"status did not update for {path}")


def main():
    owner, member, viewer, outsider = Client(), Client(), Client(), Client()
    me = owner.login("owner")
    member.login("member")
    viewer.login("viewer")
    other = outsider.login("outsider")
    work = me["workspaces"][0]
    project = "/api/v1/projects/" + work["projects"][0]["id"]
    outsider.call(project, expected=404)
    doc = owner.call(project + "/artifacts")[0]
    source = owner.call(project + "/demo/source")
    task = next(item for item in owner.call(project + "/tasks") if item["key"] == "PLT-021")
    task_path = project + "/tasks/" + task["id"]
    old_pack = owner.call(task_path + "/packs")[0]
    assert old_pack["fresh"]
    pack_path = project + "/packs/" + old_pack["id"]
    viewer.call(pack_path)
    invite = owner.call("/api/v1/workspaces/" + work["id"] + "/invitations", "POST",
                        {"email": other["email"], "role": "viewer"}, 201)
    token = invite["url"].split("#invite=")[1]
    outsider.call("/api/v1/invitations/accept", "POST", {"token": token}, 204)
    outsider.call(pack_path)
    outsider.call("/api/v1/invitations/accept", "POST", {"token": token}, 422)
    owner.call("/api/v1/workspaces/" + work["id"] + "/members/" + other["id"], "DELETE", expected=204)
    outsider.call(pack_path + "/download/json", expected=404)

    path = project + "/artifacts/" + doc["id"] + "/versions"
    viewer.call(path, "POST", {"content": source["content"]}, 403)
    owner.call(path, "POST", {"content": source["content"]}, 403, csrf="missing")
    owner.call(path, "POST", {"content": source["content"]}, 403, origin="http://untrusted.example")
    owner.call(path, "POST", {"content": "# heading only"}, 422)
    owner.call(path, "POST", {"content": "x" * (128 * 1024 + 1)}, 422)
    published = owner.call(path, "POST", {"content": source["content"]}, 202)
    repeated = owner.call(path, "POST", {"content": source["content"]}, 200)
    assert repeated["version_id"] == published["version_id"]
    assert len(owner.call(path)) == 2
    headers, value = owner.call(project + "/versions/" + published["version_id"] + "/download", raw=True)
    assert headers["Content-Type"].startswith("text/markdown") and value.decode() == source["content"]
    assert not owner.call(pack_path)["fresh"]
    compare_path = project + "/comparisons/" + published["comparison_id"]
    report = wait_for(owner, compare_path, lambda row: row["status"] in ("succeeded", "failed"))
    assert report["status"] == "succeeded", report["last_error"]
    assert report["report_mode"] == "fixture"
    changes = {row["section_key"]: row for row in report["changes"]}
    meaningful = changes["BUILD-TIME"]
    phrasing = changes["ENERGY"]
    assert meaningful["kind"] == "modified" and phrasing["kind"] == "rephrased"
    assert meaningful["affected_tasks"][0]["key"] == "PLT-021"
    assert "12 игровых часов" in meaningful["new_quote"]
    decision = project + "/changes/" + meaningful["id"] + "/review"
    member.call(decision, "POST", {"decision": "accepted", "significant": True}, 403)
    assert owner.call(decision, "POST", {"decision": "accepted", "significant": True})["updated_tasks"] == 1
    assert owner.call(decision, "POST", {"decision": "accepted", "significant": True})["already_reviewed"]
    owner.call(project + "/changes/" + phrasing["id"] + "/review", "POST",
               {"decision": "accepted", "significant": False})
    owner.call(task_path, "PATCH", {"title": task["title"], "status": task["status"], "revision": task["revision"]}, 409)
    changed = owner.call(project + "/tasks")
    assert [row["key"] for row in changed if row["needs_review"]] == ["PLT-021"]
    reviewed = owner.call(task_path)
    assert reviewed["status"] == "done"
    assert reviewed["review"] == {"comparison_id": published["comparison_id"], "change_id": meaningful["id"]}
    notes = member.call("/api/v1/notifications")
    assert len(notes) == 1 and notes[0]["payload"]["task_key"] == "PLT-021"
    assert notes[0]["payload"]["comparison_id"] == published["comparison_id"]
    member.call("/api/v1/notifications/" + notes[0]["id"] + "/read", "POST", expected=204)
    assert member.call("/api/v1/notifications")[0]["read_at"]

    repo = owner.call(project + "/repositories")[0]
    owner.call("/api/v1/webhooks/github/" + repo["id"], "POST", {"invalid": True}, 403)
    owner.call(project + "/demo/push", "POST", expected=202)
    owner.call(project + "/demo/push", "POST", expected=204)
    commits = wait_for(owner, project + "/commits", lambda rows: rows and rows[0]["job_status"] == "succeeded")
    assert len(commits) == 1 and commits[0]["tasks"][0]["key"] == "PLT-021"
    new_pack = member.call(task_path + "/packs", "POST", expected=201)
    assert not member.call(pack_path)["fresh"] and new_pack["fresh"]
    assert new_pack["manifest"]["artifact_versions"][0]["version_no"] == 2
    assert new_pack["manifest"]["linked_commits"][0]["sha"] == commits[0]["sha"]
    headers, payload = member.call(project + "/packs/" + new_pack["id"] + "/download/json", raw=True)
    assert "attachment" in headers["Content-Disposition"] and json.loads(payload)["id"] == new_pack["id"]
    assert "12 игровых часов" in new_pack["markdown"] and commits[0]["sha"] in new_pack["markdown"]
    member.call("/auth/logout", "POST", expected=204)
    member.call("/api/v1/me", expected=401)
    print("PASS  ACL, single-use invitation, CSRF, versioning, exact evidence, review, inbox, Git dedup and context")


if __name__ == "__main__":
    main()
