"""Verify OIDC and DeepSeek clients using the local protocol doubles."""
import json
import os
from urllib.request import ProxyHandler, build_opener

from smoke import Client, ORIGIN, wait_for

provider = "http://127.0.0.1:" + os.getenv("CONTINUUM_TEST_PROVIDER_PORT", "8083")
client = Client()
with client.opener.open(ORIGIN + "/auth/login", timeout=10) as response:
    assert response.geturl() == ORIGIN + "/"
    assert response.status == 200 and b"Continuum" in response.read()

me = client.call("/api/v1/me")
assert me["email"] == "reviewer@example.test" and me["name"] == "OIDC Reviewer"
client.csrf = me["csrf"]
workspace = client.call("/api/v1/workspaces", "POST", {"name": "Provider smoke"}, 201)
project = client.call("/api/v1/workspaces/" + workspace["id"] + "/projects", "POST", {"name": "Provider test", "key": "TEST"}, 201)
route = "/api/v1/projects/" + project["id"]

doc = client.call(route + "/artifacts", "POST", {"title": "Интервал", "content": "## [TIME] Интервал\nСрок 10 часов."}, 201)
path = route + "/artifacts/" + doc["id"] + "/versions"
first = client.call(path, "POST", {"content": "## [TIME] Интервал\nСрок 20 часов."}, 202)
report_path = route + "/comparisons/" + first["comparison_id"]
report = wait_for(client, report_path, lambda row: row["status"] == "succeeded")
assert report["report_mode"] == "manual"
without_proxy = build_opener(ProxyHandler({}))
def counts():
    with without_proxy.open(provider + "/counts", timeout=5) as response:
        return json.load(response)
assert counts()["requests"] == 0

client.call(route + "/settings", "PATCH", {"ai_enabled": True}, 204)
second = client.call(path, "POST", {"content": "## [TIME] Интервал\nСрок 100 часов."}, 202)
report_path = route + "/comparisons/" + second["comparison_id"]
report = wait_for(client, report_path, lambda row: row["status"] in ("failed", "succeeded"), duration=45)
assert report["status"] == "succeeded", report
assert report["report_mode"] == "deepseek"
assert report["changes"][0]["old_quote"] == "Срок 20 часов."
assert report["changes"][0]["new_quote"] == "Срок 100 часов."
assert counts() == {"requests": 5, "rate_limited": 1, "invalid_quotes": 1, "extract": 2, "compare": 2}
client.call("/auth/logout", "POST", expected=204)
client.call("/api/v1/me", expected=401)
print("PASS  OIDC code + PKCE, verified claims, external AI opt-in, 429 backoff and evidence retry")
