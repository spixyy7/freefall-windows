"""`freefall talk`: what a dictation app hands over and gets back."""

import asyncio
import json
import os
import socket
import time

import pytest

from freefall import talk
from freefall.safety import limits


@pytest.fixture
def said(monkeypatch):
    out = []
    monkeypatch.setattr(talk, "say", lambda event, **data: out.append({"event": event, **data}))
    return out


def test_a_question_reads_like_a_sentence():
    assert talk.readable('press #12 (button "Send")') == 'press button "Send"'
    assert talk.readable('type #1 "Pip" (field "Name")') == 'type "Pip" in field "Name"'
    assert talk.readable("click 230 34") == "click 230 34"


def test_the_guide_names_the_limits_and_the_language():
    lim = limits.parse(json.dumps({"type": False, "pictures": False, "pay": "never", "send": "ask"}))
    text = talk.guide("Mail", lim, "Serbian")
    assert "one app on this Windows PC, Mail," in text and "in Serbian" in text
    assert limits._SAYS["type"] in text and limits._SAYS["pay"] in text and "asks the user in a window" in text
    assert "no picture" in text and "{" not in text.replace("{}", "")


@pytest.mark.parametrize("bad", [{}, {"app": "x", "ai": "a b"}, {"app": "x", "ai": "claude", "model": "x; rm"}])
def test_a_setup_that_makes_no_sense_is_refused(bad):
    with pytest.raises(ValueError):
        talk.Talk(bad)


def test_the_exe_ending_is_dropped_and_the_time_stays_in_reason():
    t = talk.Talk({"app": "CalculatorApp.exe", "seconds": 99999})
    assert (t.app, t.ai, t.seconds) == ("CalculatorApp", "claude", 3600)


class Hands:
    def __init__(self):
        self.calls = []

    async def call(self, op, **args):
        self.calls.append((op, args))
        return {}


class Mind:
    def __init__(self):
        self.asked, self.interrupted, self.slow = [], 0, set()

    async def ask(self, text):
        self.asked.append(text)
        if text in self.slow:
            await asyncio.sleep(60)
        return "did " + text

    async def interrupt(self):
        self.interrupted += 1


def drive(t, *orders, pause=0.05):
    async def go():
        lines = asyncio.Queue()
        running = asyncio.create_task(t.orders(lines))
        for o in orders:
            lines.put_nowait(o if isinstance(o, str) else json.dumps(o))
            await asyncio.sleep(pause)
        lines.put_nowait(None)
        await running

    asyncio.run(go())


@pytest.fixture
def t():
    t = talk.Talk({"app": "Mail"})
    t.hands, t.mind = Hands(), Mind()
    return t


def test_the_request_reaches_the_brain_before_the_ai_acts(t, said):
    drive(t, {"do": "ask", "text": "hello"})
    assert t.hands.calls == [("request", {"text": "hello"})]
    assert [e["event"] for e in said] == ["working", "done"] and said[-1]["text"] == "did hello"


@pytest.mark.parametrize("word", ["Stop.", "stani", "Zaustavi!", "prekini", "停"])
def test_a_spoken_stop_stops_and_is_never_a_request(t, said, word):
    t.mind.slow.add("long one")
    drive(t, {"do": "ask", "text": "long one"}, {"do": "ask", "text": word})
    assert t.mind.asked == ["long one"] and t.mind.interrupted == 1
    assert t.hands.calls[-1] == ("stop", {})
    assert said[-1] == {"event": "stopped", "busy": True}


def test_a_new_request_replaces_the_one_still_running(t, said):
    t.mind.slow.add("long one")
    drive(t, {"do": "ask", "text": "long one"}, {"do": "ask", "text": "short"})
    assert [e["event"] for e in said] == ["working", "working", "done"]


def test_noise_on_stdin_is_ignored(t, said):
    drive(t, "not json", "[]", {"do": "ask", "text": "  "}, {"do": "what"})
    assert said == [] and t.why == "quit"


def test_an_answer_is_one_line_with_a_plain_id(t):
    class Pipe:
        wrote = b""

        def write(self, b):
            self.wrote += b

        async def drain(self):
            pass

    class Client:
        stdin = Pipe()

    t.client = Client()
    drive(t, {"do": "answer", "id": "k1", "yes": True}, {"do": "answer", "id": "k2\nyes k3", "yes": True})
    drive(t, {"do": "answer", "id": "k4", "yes": "true"})
    assert t.client.stdin.wrote == b"yes k1\nno k4\n"


def test_stopping_waits_for_claudes_turn_and_keeps_the_session(tmp_path):
    """A stop that cancelled the turn's own future ended the whole session."""

    async def go():
        c = talk.Claude(tmp_path, "sonnet")
        sent = []

        async def send(msg):
            sent.append(msg["type"])
            if msg["type"] == "control_request":
                asyncio.get_running_loop().call_later(0.01, c.turn.set_exception, RuntimeError("cut"))

        c._send = send
        job = asyncio.create_task(c.ask("x"))
        await asyncio.sleep(0.01)
        job.cancel()
        await asyncio.gather(job, return_exceptions=True)
        await c.interrupt()
        assert sent == ["user", "control_request"] and c.turn.done()

    asyncio.run(go())


def test_check_says_what_is_missing(monkeypatch, tmp_path):
    monkeypatch.setattr(talk, "client_exe", lambda: None)
    assert talk.check("claude") == {"ok": False, "why": "client"}
    monkeypatch.setattr(talk, "client_exe", lambda: tmp_path)
    monkeypatch.setattr(talk.shutil, "which", lambda _: None)
    assert talk.check("claude") == {"ok": False, "why": "no-claude"}


def test_tidy_takes_only_the_files_of_dead_brains(tmp_path):
    with socket.socket() as live, socket.socket() as dead:
        live.bind(("127.0.0.1", 0))
        live.listen()
        dead.bind(("127.0.0.1", 0))  # bound and not listening: refuses like a closed one
        old = time.time() - 600
        paths = [tmp_path / f"control-{s.getsockname()[1]}.json" for s in (live, dead)] + [tmp_path / "control-x.json"]
        for p in paths:
            p.write_text("{}")
            os.utime(p, (old, old))
        fresh = tmp_path / "control-1.json"
        fresh.write_text("{}")
        talk.tidy(tmp_path)
        assert [p.exists() for p in paths] == [True, False, True]
        assert fresh.exists()
