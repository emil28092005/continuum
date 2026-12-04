"""Exercise streamed answers, the project context bank and a log on a working branch."""
import base64
import json
import os
import time
import urllib.request
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from threading import Thread
from urllib.parse import parse_qs, urlsplit

from smoke import Client, ORIGIN, wait_for

REPO = "example-team/assistant-context"
MAIN, WORKING = "a" * 40, "b" * 40
LOG_PATH = "Project_Log.md"
LOG = "# Project log\n\nStage 7 moved overhaul decisions to the visual workstream.\n"
GENERATED = '{\n  "notes": "aurora-banking-marker"\n}'


class GitHub(BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def do_GET(self):
        url = urlsplit(self.path)
        query = parse_qs(url.query)
        repo = "/repos/" + REPO
        ref = query.get("ref", ["main"])[0]
        if url.path == repo:
            data = {"default_branch": "main"}
        elif url.path == repo + "/branches":
            data = [{"name": "main", "commit": {"sha": MAIN}},
                    {"name": "feature/visual", "commit": {"sha": WORKING}}]
        elif url.path == repo + "/commits":
            sha = query["sha"][0]
            data = [{"sha": sha, "commit": {"message": "Git fixture commit",
                    "committer": {"date": f"2026-01-0{1 if sha == MAIN else 2}T12:00:00Z"}}}]
        elif url.path == repo + "/contents":
            data = [{"type": "file", "path": LOG_PATH, "sha": "c" * 40, "size": len(LOG)}] if ref in (WORKING, "feature/visual") else []
        elif url.path == repo + "/contents/" + LOG_PATH and ref in (WORKING, "feature/visual"):
            data = {"type": "file", "encoding": "base64", "sha": "c" * 40, "size": len(LOG),
                    "content": base64.b64encode(LOG.encode()).decode()}
        else:
            self.send_error(404)
            return
        body = json.dumps(data).encode()
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)


def updates(client, path):
    request = urllib.request.Request(ORIGIN + path, headers={"Accept": "text/event-stream"})
    events = []
    until = time.monotonic() + 25
    with client.opener.open(request, timeout=15) as response:
        assert response.headers["Content-Type"].startswith("text/event-stream")
        for line in response:
            if line.startswith(b"data:"):
                events.append(json.loads(line.removeprefix(b"data:").strip()))
                if events[-1]["status"] in ("succeeded", "failed"):
                    break
            assert time.monotonic() < until, events
    return events


def main():
    api = urlsplit(os.environ["GITHUB_TEST_API_BASE"])
    owner, member, viewer, outsider = Client(), Client(), Client(), Client()
    with ThreadingHTTPServer(("127.0.0.1", api.port), GitHub) as github:
        Thread(target=github.serve_forever, daemon=True).start()
        try:
            space = owner.login("owner")["workspaces"][0]
            member.login("member")
            viewer.login("viewer")
            outsider.login("outsider")
            project = "/api/v1/projects/" + next(item["id"] for item in space["projects"] if item["key"] == "PLT")
            turns = project + "/assistant/turns"
            bank = project + "/assistant/context"
            assert owner.call(bank) == []
            owner.call(project + "/settings", "PATCH", {"ai_enabled": True}, 204)
            repo = owner.call(project + "/repositories", "POST", {"full_name": REPO, "track_all": True}, 201)
            wait_for(owner, project + "/repositories", lambda rows: any(
                row["id"] == repo["id"] and row["import_status"] == "succeeded" for row in rows))
            identifier = owner.call(turns, "POST", {"question": "Project log"}, 202)["id"]
            stream = f"{turns}/{identifier}/stream"
            viewer.call(stream, expected=404)
            history = updates(owner, stream)
            assert any(item["preview"] and item["status"] == "running" for item in history), history
            assert history[-1]["status"] == "succeeded", history
            assert "visual workstream" in history[-1]["citations"][0]["quote"], history[-1]
            assert f"/blob/{WORKING}/{LOG_PATH}" in history[-1]["citations"][0]["href"]

            body = {"question": "Создай контекстный файл notes.json с произвольными идеями."}
            viewer.call(turns, "POST", body, 403)
            file_id = member.call(turns, "POST", body, 202)["id"]
            saved_turn = updates(member, f"{turns}/{file_id}/stream")[-1]
            assert saved_turn["status"] == "succeeded" and saved_turn["context_file"]["filename"] == "notes.json", saved_turn
            assert not saved_turn["citations"]
            assert viewer.call(bank)[0]["id"] == file_id
            file_path = bank + "/" + file_id
            assert viewer.call(file_path)["content"] == GENERATED
            headers, payload = viewer.call(file_path + "/download", raw=True)
            assert 'filename="notes.json"' in headers["Content-Disposition"] and payload.decode() == GENERATED
            outsider.call(file_path, expected=404)
            identifier = viewer.call(turns, "POST", {"question": "Что хранится в notes.json?"}, 202)["id"]
            read_back = updates(viewer, f"{turns}/{identifier}/stream")[-1]
            assert "aurora-banking-marker" in read_back["citations"][0]["quote"], read_back
        finally:
            github.shutdown()
    print("PASS  streamed text, working-branch Project Log, shared generated file and bank retrieval")


if __name__ == "__main__":
    main()
