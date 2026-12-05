"""Ephemeral OIDC and DeepSeek protocol doubles for local integration tests."""
import base64
import hashlib
import json
import os
import secrets
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.parse import parse_qs, urlencode, urlsplit

import jwt
from cryptography.hazmat.primitives.asymmetric import rsa

PORT = int(os.getenv("CONTINUUM_TEST_PROVIDER_PORT", "8083"))
ISSUER = f"http://127.0.0.1:{PORT}"
ORIGIN = os.getenv("CONTINUUM_TEST_ORIGIN", "http://127.0.0.1:8080")
key = rsa.generate_private_key(public_exponent=65537, key_size=2048)
jwk = jwt.algorithms.RSAAlgorithm.to_jwk(key.public_key(), as_dict=True)
jwk.update(kid="local-fixture", alg="RS256", use="sig")
codes = {}
calls = {"requests": 0, "rate_limited": 0, "invalid_quotes": 0, "extract": 0, "compare": 0}


class Handler(BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def send_json(self, status, value, headers=None):
        data = json.dumps(value).encode()
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(data)))
        for name, value in (headers or {}).items():
            self.send_header(name, value)
        self.end_headers()
        self.wfile.write(data)

    def do_GET(self):
        target = urlsplit(self.path)
        if target.path == "/.well-known/openid-configuration":
            self.send_json(200, {
                "issuer": ISSUER, "authorization_endpoint": ISSUER + "/authorize",
                "token_endpoint": ISSUER + "/token", "jwks_uri": ISSUER + "/jwks",
                "response_types_supported": ["code"], "subject_types_supported": ["public"],
                "id_token_signing_alg_values_supported": ["RS256"],
                "code_challenge_methods_supported": ["S256"],
            })
        elif target.path == "/jwks":
            self.send_json(200, {"keys": [jwk]})
        elif target.path == "/counts":
            self.send_json(200, calls)
        elif target.path == "/authorize":
            query = {key: value[0] for key, value in parse_qs(target.query).items()}
            if query.get("client_id") != "continuum" or query.get("code_challenge_method") != "S256":
                self.send_json(400, {"error": "invalid_request"})
                return
            assert query["redirect_uri"] == ORIGIN + "/auth/callback"
            assert set(query["scope"].split()) == {"openid", "profile", "email"}
            code = secrets.token_hex(18)
            codes[code] = (query["nonce"], query["code_challenge"], query["redirect_uri"])
            self.send_response(302)
            self.send_header("Location", query["redirect_uri"] + "?" + urlencode({"code": code, "state": query["state"]}))
            self.end_headers()
        else:
            self.send_json(404, {})

    def do_POST(self):
        body = self.rfile.read(int(self.headers["Content-Length"]))
        if self.path == "/token":
            auth = self.headers.get("Authorization", "")
            assert auth == "Basic " + base64.b64encode(b"continuum:fixture-client-secret").decode()
            values = {key: value[0] for key, value in parse_qs(body.decode()).items()}
            nonce, expected, redirect = codes.pop(values["code"])
            actual = base64.urlsafe_b64encode(hashlib.sha256(values["code_verifier"].encode()).digest()).decode().rstrip("=")
            assert values["redirect_uri"] == redirect and actual == expected
            access = "local-fixture-access"
            at_hash = base64.urlsafe_b64encode(hashlib.sha256(access.encode()).digest()[:16]).decode().rstrip("=")
            now = int(time.time())
            claims = {"iss": ISSUER, "aud": "continuum", "sub": "reviewer", "iat": now, "exp": now + 120,
                      "email": "reviewer@example.test", "email_verified": True, "name": "OIDC Reviewer",
                      "nonce": nonce, "at_hash": at_hash}
            token = jwt.encode(claims, key, algorithm="RS256", headers={"kid": "local-fixture"})
            self.send_json(200, {"token_type": "Bearer", "access_token": access, "id_token": token})
        elif self.path == "/chat/completions":
            auth = self.headers.get("Authorization", "")
            assert auth == "Bearer fixture-key"
            payload = json.loads(body)
            assert payload["response_format"] == {"type": "json_object"}
            assert payload["model"] == "fixture-model"
            calls["requests"] += 1
            if calls["requests"] == 1:
                calls["rate_limited"] += 1
                self.send_json(429, {"message": "fixture rate limit"}, {"Retry-After": "1"})
                return
            context = json.loads(payload["messages"][1]["content"])
            if "search_query" in context:
                terms = ["release pending builders"] if "бронь бригады" in context["search_query"] else []
                result = {"terms": terms}
            elif "working_draft" in context:
                details = context["clarifications"]
                result = {
                    "title": "Сохранить позицию в диалоге",
                    "description": context["message"],
                    "steps": details[-1] if details else "",
                    "acceptance": "После загрузки продолжается предыдущая реплика.",
                    "question": None if details else "Как воспроизвести сбой?",
                }
            elif context.get("create_context"):
                note = "aurora-banking-marker"
                if "первая версия" in context["question"].lower():
                    note = "aurora-banking-marker, черновик"
                result = {"answer": json.dumps({"notes": note}, ensure_ascii=False, indent=2), "filename": "notes.json"}
            elif "sources" in context:
                calls["answers"] = calls.get("answers", 0) + 1
                self_question = "возможности" in context["question"].lower()
                sources = context["sources"]
                if self_question:
                    selected = [next(item for item in sources if item["kind"] == "assistant_capabilities")]
                elif "verify combined context" in context["question"].lower():
                    selected = [item for item in sources if item["kind"] == "repository_code"]
                    assert any("void ReorderIncubationQueue" in item["text"] and "Atmosphere.Layout()" in item["text"]
                               for item in selected), sources
                    assert any("class Atmosphere" in item["text"] and "AirDensity" in item["text"]
                               for item in selected), sources
                    selected += [next(item for item in sources if item["kind"] == kind)
                                 for kind in ("repository_overview", "task", "document", "context_file")]
                elif "verify branch comparison" in context["question"].lower():
                    selected = [item for item in sources if item["kind"] == "repository_code"]
                    assert any("· develop · " in item["title"] for item in selected), sources
                    assert any("· feature/visual · " in item["title"] for item in selected), sources
                else:
                    selected = sources[:1]
                result = {"answer": "Я ассистент проекта в Continuum." if self_question else "Сведения подтверждены источником проекта.", "insufficient": False,
                          "citations": [{"source": item["number"], "quote": item["text"].strip()[:100]} for item in selected]}
            elif "pairs" in context:
                calls["extract"] += 1
                result = {"requirements": [
                    {"key": pair["key"], "side": side, "statement": pair[side].strip(), "quote": pair[side].strip()}
                    for pair in context["pairs"] for side in ("old", "new") if pair[side]
                ]}
            else:
                calls["compare"] += 1
                evidence = {item["side"]: item for item in context["requirements"]}
                before = evidence["old"]["quote"]
                if calls["compare"] == 1:
                    calls["invalid_quotes"] += 1
                    before = "Цитата, которой нет в документе"
                result = {"changes": [
                    {"key": evidence["new"]["key"], "kind": "modified", "summary": "Число изменилось.",
                     "old_quote": before, "new_quote": evidence["new"]["quote"]}
                ]}
            usage = {"prompt_tokens": 72, "completion_tokens": 45, "total_tokens": 117}
            if payload.get("stream"):
                self.send_response(200)
                self.send_header("Content-Type", "text/event-stream")
                self.end_headers()
                content = json.dumps(result, ensure_ascii=False)
                try:
                    self.wfile.write(b": keep-alive\r\n\r\n")
                    for part in (content[:23], content[23:]):
                        frame = json.dumps({"choices": [{"delta": {"content": part}, "finish_reason": None}]}, ensure_ascii=False)
                        self.wfile.write(f"data: {frame}\r\n\r\n".encode())
                        self.wfile.flush()
                        time.sleep(0.48)
                    final = json.dumps({"choices": [{"delta": {}, "finish_reason": "stop"}], "usage": usage})
                    self.wfile.write(f"data: {final}\n\ndata: [DONE]\n\n".encode())
                except (BrokenPipeError, ConnectionResetError):
                    pass
            else:
                self.send_json(200, {"choices": [{"finish_reason": "stop", "message": {"content": json.dumps(result)}}],
                                     "usage": usage})
        else:
            self.send_json(404, {})


ThreadingHTTPServer(("127.0.0.1", PORT), Handler).serve_forever()
