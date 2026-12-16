"""Which AI `freefall talk` can use: keys, models, signing in."""

import json
import subprocess

import httpx
import pytest

from freefall import talk, talk_ai


def server(routes):
    asked = []

    def answer(request):
        asked.append(request)
        code, body = routes[request.url.path]
        return httpx.Response(code, json=body)

    return httpx.MockTransport(answer), asked


@pytest.fixture(autouse=True)
def no_keys(monkeypatch):
    for names in talk_ai.DEFAULT_KEY_ENVS.values():
        for name in names:
            monkeypatch.setenv(name, "x")  # so that whatever a test sets is undone
            monkeypatch.delenv(name)


def test_a_key_leaves_the_environment_once_it_is_taken(monkeypatch):
    monkeypatch.setenv(talk_ai.KEY_ENV, " sk-1 ")
    assert talk_ai.take_key() == "sk-1" and talk_ai.take_key() == ""


def test_claude_is_on_the_plan_or_on_the_key_and_never_on_another_one(monkeypatch):
    monkeypatch.setenv("ANTHROPIC_API_KEY", "of-the-computer")
    assert "ANTHROPIC_API_KEY" not in talk_ai.claude_env("plan", "")
    assert talk_ai.claude_env("key", "mine")["ANTHROPIC_API_KEY"] == "mine"
    assert talk_ai.claude_env("", "")["ANTHROPIC_API_KEY"] == "of-the-computer", "nobody chose"


def test_only_models_that_can_look_and_answer_are_listed():
    rows = [{"id": i} for i in ("gpt-6-luna", "gpt-6-audio", "text-embedding-3", "o9", "whisper-1", "gpt-image-2")]
    t, asked = server({"/v1/models": (200, {"data": rows})})
    assert [m["id"] for m in talk_ai.listed("openai", "k", t)] == ["gpt-6-luna", "o9"]
    assert asked[0].headers["authorization"] == "Bearer k"
    t, asked = server({"/v1beta/models": (200, {"models": [
        {"name": "models/gemini-x", "displayName": "Gemini X", "supportedGenerationMethods": ["generateContent"]},
        {"name": "models/aqa", "supportedGenerationMethods": ["generateAnswer"]},
    ]})})
    assert talk_ai.listed("gemini", "k", t) == [{"id": "gemini-x", "name": "Gemini X"}]
    assert asked[0].headers["x-goog-api-key"] == "k" and "k" not in str(asked[0].url.query)


@pytest.mark.parametrize("code,why", [(401, "bad-key"), (403, "bad-key"), (500, "unreachable")])
def test_a_refusal_says_why(code, why):
    t, _ = server({"/v1/models": (code, {})})
    with pytest.raises(talk_ai.NotReady) as no:
        talk_ai.listed("anthropic", "k", t)
    assert no.value.why == why


def test_a_public_list_of_models_does_not_make_a_key_good():
    t, _ = server({"/api/v1/key": (401, {}), "/api/v1/models": (200, {"data": []})})
    with pytest.raises(talk_ai.NotReady):
        talk_ai.listed("openrouter", "k", t)


def test_pictures_of_the_screen_do_not_go_out_unencrypted(monkeypatch):
    monkeypatch.setenv("FREEFALL_OPENAI_COMPATIBLE_BASE_URL", "x")  # undone afterwards
    assert talk_ai.models("openai-compatible", "key", "", "http://10.1.2.3:8000/v1") == {"ok": False, "why": "open-address"}


def test_a_model_the_maker_does_not_have_is_said(monkeypatch):
    monkeypatch.setattr(talk_ai, "listed", lambda vendor, key: [{"id": "there:latest", "name": "There"}])
    assert talk_ai.check_other("ollama:there", "key")["ok"]
    assert talk_ai.check_other("ollama:gone", "key") == {"ok": False, "why": "no-model"}
    assert talk_ai.check_other("gemini:x", "key") == {"ok": False, "why": "no-key"}


def test_signing_in_runs_the_makers_own_program_and_then_looks(monkeypatch):
    ran = []
    monkeypatch.setattr(talk_ai.shutil, "which", lambda name: "C:/claude.exe")

    def run(argv, **kw):
        ran.append((argv, kw))
        signed = any(a[2] == "login" for a, _ in ran)
        return subprocess.CompletedProcess(argv, 0, json.dumps({"loggedIn": signed, "subscriptionType": "max"}).encode())

    monkeypatch.setattr(talk_ai.subprocess, "run", run)
    assert talk_ai.sign_in("claude") == {"ok": True, "plan": "max"}
    assert [a[2] for a, _ in ran] == ["status", "login", "status"] and ran[1][1]["stdout"] == subprocess.DEVNULL
    assert talk_ai.sign_in("gemini:x") == {"ok": False, "why": "bad-ai"}


def test_the_key_never_shows_in_an_answer(monkeypatch, capsys):
    monkeypatch.setattr(talk, "client_exe", lambda: "x")
    monkeypatch.setattr(talk_ai.shutil, "which", lambda name: "C:/claude.exe")
    monkeypatch.setenv(talk_ai.KEY_ENV, "sk-secret")
    monkeypatch.setattr(talk_ai, "listed", lambda vendor, key: [])
    assert talk.main(check_ai="claude", access="key") == 0
    out = capsys.readouterr().out
    assert json.loads(out)["ok"] and "secret" not in out


def test_thinking_effort_reaches_openai():
    from freefall.config import Config
    from freefall.providers.openai_responses import create

    assert create("m", Config(reasoning_effort="high")).effort == "high" and create("m", Config()).effort == ""


@pytest.mark.parametrize("effort", ["", "high"])
def test_thinking_effort_reaches_the_others_in_their_own_words(effort):
    from freefall.config import Config
    from freefall.providers import gemini, openrouter, vercel
    from freefall.providers.base import Message

    cfg, said = Config(reasoning_effort=effort), [Message("user", "hi")]
    assert gemini.create("gemini-4-flash", cfg).thinking == {"thinkingLevel": effort or "low"}
    assert gemini.create("gemini-2.5-pro", cfg).thinking == ({"thinkingBudget": 24576} if effort else None)
    p = openrouter.create("x/y", cfg).payload(said, [], 100)
    assert p["reasoning"] == ({"effort": "high"} if effort else {"enabled": False}) and "reasoning_effort" not in p
    p = vercel.create("x/y", cfg).request(said, [], [], 100)
    assert p.get("reasoning") == ({"effort": "high"} if effort else None) and "reasoning_effort" not in p


def test_signing_in_opens_nothing_when_it_is_done_already(monkeypatch):
    monkeypatch.setattr(talk_ai, "check_claude", lambda access="", key="": {"ok": True, "plan": "max"})
    monkeypatch.setattr(talk_ai.subprocess, "run", lambda *a, **k: pytest.fail("opened"))
    assert talk_ai.sign_in("claude")["ok"]
