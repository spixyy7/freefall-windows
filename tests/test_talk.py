"""`freefall talk`: what a dictation app hands over and gets back."""

import asyncio
import contextlib
import json
import os
import socket
import time
from types import SimpleNamespace

import pytest

from freefall import talk
from freefall.safety import limits


@pytest.fixture
def said(monkeypatch):
    out = []
    monkeypatch.setattr(talk, "say", lambda event, **data: out.append({"event": event, **data}))
    return out


def test_always_answers_the_next_question_about_the_same(said):
    t = talk.Talk({"app": "X", "ai": "claude"})
    wrote = []

    class Client:
        stdin = SimpleNamespace(write=wrote.append, drain=lambda: asyncio.sleep(0))

        def __init__(self, *lines):
            self.lines = [f"{x}\n".encode() for x in lines]
            self.stdout = self

        async def readline(self):
            return self.lines.pop(0) if self.lines else b""

    async def go():
        for lines in (["ask a_send press button"], ["ask b_send press button", "ask c_pay press button", "ask d_send_pay press"]):
            t.client = Client(*lines)
            with contextlib.suppress(Exception):
                await t.listen_to(t.client)
            if len(wrote) == 0:
                await t.answer("a_send", True, always=True)

    asyncio.run(go())
    assert wrote == [b"yes a_send\n", b"yes b_send\n"]
    assert [(d["id"], d["about"]) for d in said if d["event"] == "question"] == [
        ("a_send", ["send"]), ("c_pay", ["pay"]), ("d_send_pay", ["send", "pay"])
    ]  # fmt: skip


def test_every_ai_is_said_to_work_once_a_step_came_back(monkeypatch):
    """Only Claude Code tells what it does; with Codex the host said "thinking" to the end."""
    said = []
    monkeypatch.setattr(talk, "say", lambda event, **data: said.append(event))

    class Out:
        def __init__(self, *lines):
            self.lines = [f"{x}\n".encode() for x in lines]

        async def readline(self):
            return self.lines.pop(0) if self.lines else b""

    async def go(ai):
        t = talk.Talk(dict(app="Mail", ai=ai, switch=True))
        for _ in range(2):
            t.working, t.acted, t.client = True, False, type("C", (), {})()
            t.client.stdout = Out("c_000000000001 ok=true ", "c_000000000002 ok=true ")
            with contextlib.suppress(Exception):
                await t.listen_to(t.client)

    asyncio.run(go("chatgpt"))
    assert [e for e in said if e == "doing"] == ["doing"] * 2, "once for each request"
    said.clear()
    asyncio.run(go("claude"))
    assert "doing" not in said, "it says so itself"


def test_shortcuts_that_are_taken_are_named_to_every_ai():
    """Ctrl+T started the agent, so a new tab asked for with it was refused each time."""
    asked = []

    class Hands:
        async def call(self, op, **args):
            asked.append(args.get("text"))
            return dict(elements=["#1"], state="done", notes=["ok"])

    setup = dict(app="Brave", ai="chatgpt", whole=True, free=True, reserved=["Control+T"])
    for free in (True, False):
        t = talk.Talk({**setup, "free": free})
        asyncio.run(talk.Planner(Hands(), "", t).plan("open a new tab"))
        assert ("use a menu or button instead: Control+T." in asked[-1]) is free


@pytest.mark.parametrize("ai", ["chatgpt", "openai:gpt", "ollama:local", "anthropic:claude"])
def test_simple_commands_use_the_host_and_session_before_prompt_hints(monkeypatch, ai):
    class Bridge:
        def __init__(self):
            self.calls = []

        async def call(self, op, **args):
            self.calls.append((op, args))
            assert op == "run_task", "the planner already waits for a fresh frame and its controls"
            return dict(state="done", notes=["ok"])

    async def go():
        t = talk.Talk(
            dict(
                app="Mail",
                ai=ai,
                switch=True,
                whole=True,
                free=True,
                memory=True,
                notes=["Open Chrome"],
                reserved=["Control+T"],
            )
        )
        hands, opened = Bridge(), []

        async def use(name):
            opened.append(name)
            return "blocked" if name == "Excel" else ""

        t.use_app = use
        mind = talk.Planner(hands, "English", t)
        assert await mind.ask("Otvori Brave.") == "Brave"
        with pytest.raises(RuntimeError, match="go-blocked"):
            await mind.ask("Open Excel")
        assert opened == ["Brave", "Excel"] and not hands.calls
        assert await mind.ask("Skroluj dole!") == ""
        assert hands.calls == [("run_task", {"text": "scroll down", "mode": "drive"})]
        for text in ["Open Chrome and type a reply", "don't open Chrome", "open Word\nthen send", "open a new tab"]:
            assert await mind.ask(text) == "ok"
            prompt = hands.calls[-1][1]["text"]
            assert text in prompt and "Control+T" in prompt and "Open Chrome" in prompt
        assert len(opened) == 2
        t.free = False
        assert await mind.quick("Open Brave") is None
        t.free, t.switch = True, False
        assert await mind.quick("Open Brave") is None
        t.switch, t.limits = True, limits.Limits(press=False, scroll=False)
        assert await mind.quick("Open Brave") is None and await mind.quick("scroll down") is None

    monkeypatch.setattr(talk.sound, "there", lambda: False)
    asyncio.run(go())


@pytest.mark.parametrize("speed", ["", "fast", "standard", "unknown"])
def test_chatgpt_speed_reaches_only_the_codex_planner(speed, monkeypatch):
    monkeypatch.delenv("FREEFALL_CODEX_SPEED", raising=False)

    async def go(ai):
        t = talk.Talk(dict(app="Mail", ai=ai, speed=speed, effort="low"))

        async def part(*args, **kw):
            expected = speed if ai == "chatgpt" and speed in ("fast", "standard") else None
            assert kw["env"].get("FREEFALL_CODEX_SPEED") == expected
            raise RuntimeError("checked")

        t.part = part
        with pytest.raises(RuntimeError, match="checked"):
            await t.start_brain()

    for ai in ["chatgpt", "openai:gpt-6-luna", "claude"]:
        asyncio.run(go(ai))


def test_a_question_reads_like_a_sentence():
    assert talk.readable('press #12 (button "Send")') == 'press button "Send"'
    assert talk.readable('type #1 "Pip" (field "Name")') == 'type "Pip" in field "Name"'
    assert talk.readable("click 230 34") == "click 230 34"


def test_the_guide_names_the_limits_and_the_language():
    lim = limits.parse(json.dumps({"type": False, "pictures": False, "pay": "never", "send": "ask"}))
    text = talk.guide("Mail", lim, "Serbian")
    assert "one app at a time on this Windows PC" in text and "It is Mail;" in text and "in Serbian" in text
    assert "freefall_use_app" not in text and "Nothing else of the screen" in text
    assert limits._SAYS["type"] in text and limits._SAYS["pay"] in text and "asks the user in a window" in text
    assert "no picture" in text and "{" not in text.replace("{}", "")


def test_the_guide_says_what_else_it_sees_and_where_else_it_may_go():
    text = talk.guide("Mail", limits.parse("{}"), switch=True, whole=True)
    assert "You start in Mail" in text and "whole screen" in text and "Black areas" in text
    assert "freefall_use_app(name) goes to another app" in text and "{" not in text
    assert "Start with freefall_use_app" in talk.guide("", limits.parse("{}"), switch=True)
    blind = limits.parse(json.dumps({"pictures": False}))
    assert "whole screen" not in talk.guide("Mail", blind, whole=True)


@pytest.mark.parametrize("bad", [{"app": "x", "effort": "huge"}, {"app": ""}, {"app": "x", "never": "KeePass"}, {"app": "x", "ai": "a b"}, {"app": "x", "ai": "claude", "model": "x; rm"}])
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
        return {"elements": ["#1 button"]} if op == "observe" else {}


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
    t.client = object()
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


def test_claude_can_interrupt_a_slow_answer_with_a_local_command(t, said):
    opened = []

    async def use(name):
        opened.append(name)
        return ""

    t.use_app = use
    t.switch = t.free = True
    t.client = None
    t.mind.slow.add("long one")
    drive(t, {"do": "ask", "text": "long one"}, {"do": "ask", "text": "Otvori Brave!"})
    assert t.mind.asked == ["long one"] and t.mind.interrupted == 1
    assert opened == ["Brave"] and said[-1]["text"] == "Brave"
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


class Going(talk.Talk):
    """Apps open at once; the host answers as `answers` says."""

    def __init__(self, answers, app="Mail", **setup):
        super().__init__({"app": app, "switch": True, **setup})
        self.hands, self.answers, self.opened = Hands(), answers, []
        self.client = object() if app else None

    async def end_client(self):
        self.client = None

    async def start_client(self):
        self.client = object()
        self.opened.append(self.app)

    def reply(self, event, **data):
        if event == "app":
            got = self.answers.get(data["name"], dict(ok=False, why="none", open=["Mail", "Excel"]))
            asyncio.get_running_loop().call_soon(self.asked[data["id"]].set_result, got)


def test_going_to_another_app_takes_the_request_along(monkeypatch):
    async def go():
        t = Going({"excel": dict(ok=True, app="EXCEL.exe"), "vault": dict(ok=False, why="blocked")})
        monkeypatch.setattr(talk, "say", t.reply)
        t.request = "add it up in excel"
        assert await t.use_app("excel") == "" and t.opened == ["EXCEL"]
        assert t.hands.calls[-1] == ("request", {"text": "add it up in excel"})
        assert await t.use_app("excel") == "" and t.opened == ["EXCEL"], "already there"
        assert await t.use_app("vault") == "blocked" and t.app == "EXCEL"
        assert await t.use_app("nothing") == "none" and t.open_apps == ["Mail", "Excel"]
        assert not t.asked

    asyncio.run(go())


def test_a_request_can_be_about_the_app_the_user_went_to(said):
    t = Going({})
    t.mind = Mind()
    ask = dict(do="ask", text="make it bold")
    drive(t, {**ask, "app": "mail.exe"}, {**ask, "app": "WINWORD"}, {**ask, "app": "WINWORD"}, {**ask, "app": ""}, ask)
    assert t.opened == ["WINWORD"] and t.app == ""
    first, went, stayed, kept, last = t.mind.asked
    assert first == stayed == last == "make it bold"
    assert went == "(The user is in WINWORD now, and so are you.)\n\nmake it bold"
    assert kept.startswith("(The app in front is kept from you now.") and t.client is None
    assert [e["event"] for e in said] == ["working", "done"] * 5


def test_an_app_that_cannot_be_shared_does_not_end_the_conversation(said):
    class Elevated(Going):
        async def start_client(self):
            raise RuntimeError("app: no window")

    t = Elevated({})
    t.mind = Mind()
    drive(t, {"do": "ask", "text": "open the calculator", "app": "regedit"})
    assert t.app == "" and t.mind.asked[0].endswith("\n\nopen the calculator") and said[-1]["event"] == "done"


def test_a_session_for_one_app_stays_in_it(t, said):
    drive(t, {"do": "ask", "text": "hello", "app": "Excel"})
    assert t.app == "Mail" and t.mind.asked == ["hello"]


def test_a_planner_changes_apps_by_its_closing_note(monkeypatch):
    async def go():
        t = Going({"Excel": dict(ok=True, app="EXCEL"), "open excel": dict(ok=True, app="EXCEL")})
        monkeypatch.setattr(talk, "say", t.reply)
        mind = talk.Planner(t.hands, "", t)
        notes, plans = iter(['USE_APP: "Excel".', "The total is 5."]), []

        async def plan(text):
            plans.append(text)
            return next(notes)

        mind.plan = plan
        assert await mind.ask("add it up") == "The total is 5."
        assert "You are in Mail" in plans[0] and "You came to EXCEL for this" in plans[1]
        # No app to begin with: the request itself says which one.
        t.app, t.client, notes = "", None, iter(["It is open."])
        assert await mind.ask("open excel") == "It is open." and t.opened == ["EXCEL", "EXCEL"]
        notes = iter(["USE_APP: vault"])
        with pytest.raises(RuntimeError, match="^go-none$"):
            await mind.ask("now the vault")
        # With the whole screen, a name nobody knows is not the end: it opens the app itself.
        t.free, notes = True, iter(["USE_APP: vault", "It is open."])
        assert await mind.ask("now the vault") == "It is open."
        assert "No app was found by the name vault. Open it yourself" in plans[-1]

    asyncio.run(go())


def test_an_app_closed_under_a_request_is_named_as_the_reason(said):
    class Refused(Mind):
        async def ask(self, text):
            raise ValueError("no app is connected: the user stopped Freefall or closed the app")

    async def go():
        t = Going({})
        t.mind, t.client = Refused(), None
        await t.ask("write it")
        t.client = object()
        await t.ask("write it")

    asyncio.run(go())
    assert [e["why"].split(":")[0] for e in said] == ["app", "no app is connected"]


def test_the_tool_of_claude_code_needs_the_token_and_gets_words(monkeypatch):
    async def go():
        t = Going({"excel": dict(ok=True, app="EXCEL")})
        monkeypatch.setattr(talk, "say", t.reply)
        t.token = "right"
        door = await asyncio.start_server(t.serve_tool, "127.0.0.1", 0)

        async def order(**o):
            r, w = await asyncio.open_connection(*door.sockets[0].getsockname())
            w.write(json.dumps(o).encode() + b"\n")
            got = await r.read()
            w.close()
            return json.loads(got) if got else None

        assert await order(token="wrong", name="excel") is None and t.opened == []
        assert (await order(token="right", name="excel"))["say"].startswith("You are in EXCEL now")
        # Asking for the app it is in means it has the name of another wrong.
        t.answers["excel"]["open"] = ["Mail", "Excel"]
        again = await order(token="right", name="excel")
        assert again["ok"] and again["say"].startswith("You were in EXCEL already") and "Open now: Mail" in again["say"]
        missing = await order(token="right", name="what")
        assert missing["ok"] is False and "Open now: Mail, Excel." in missing["say"]
        door.close()

    asyncio.run(go())


def test_stopping_answers_the_question_where_to_go(said):
    async def go():
        t = Going({})
        t.mind = Mind()
        going = asyncio.create_task(t.use_app("excel"))
        await asyncio.sleep(0.01)
        await t.halt()
        assert await going == "stopped" and t.opened == []

    asyncio.run(go())


def test_the_notes_are_in_the_guide_only_when_it_has_a_memory():
    lim = limits.parse("{}")
    assert "memory" not in talk.guide("Mail", lim)
    assert "There are none yet" in talk.guide("Mail", lim, notes=[])
    text = talk.guide("Mail", lim, notes=["In WeChat, Mia {K} is Mia from work."])
    assert "- In WeChat, Mia {K} is Mia from work." in text and "freefall_remember(note)" in text
    t = talk.Talk({"app": "Mail", "memory": True, "notes": [" a \n b ", "", "x" * 5000]})
    assert t.notes == ["a b", "x" * talk.NOTE_CHARS]
    assert talk.Talk({"app": "Mail", "notes": ["a"]}).notes is None
    with pytest.raises(ValueError):
        talk.Talk({"app": "Mail", "memory": True, "notes": "a"})


def test_a_note_is_kept_by_the_program_that_started_this(said):
    async def go():
        t = talk.Talk({"app": "Mail", "memory": True, "notes": ["old"]})
        lines = asyncio.Queue()
        orders = asyncio.create_task(t.orders(lines))

        async def keep(answer, *what):
            asking = asyncio.create_task(t.remember(*what))
            await asyncio.sleep(0.01)
            lines.put_nowait(json.dumps(dict(do="memory", id=said[-1]["id"], **answer)))
            return await asking

        assert await keep(dict(ok=True, notes=["old", "new"]), "new") == "" and t.notes == ["old", "new"]
        assert said[-1] == {"event": "memory", "id": "m1", "add": "new", "drop": ""}
        assert await keep(dict(ok=False, why="no"), "other") == "no" and t.notes == ["old", "new"]
        assert await t.remember("", "") == "none", "nothing to keep is not asked about"
        lines.put_nowait(None)
        await orders

    asyncio.run(go())


def test_notes_the_user_changed_are_told_with_the_next_request(said):
    t = talk.Talk({"app": "Mail", "memory": True, "notes": ["old"]})
    t.hands, t.mind, t.client = Hands(), Mind(), object()
    drive(t, {"do": "ask", "text": "one"}, {"do": "notes", "notes": ["mine"]}, {"do": "ask", "text": "two"}, {"do": "ask", "text": "three"})
    assert t.mind.asked[0] == "one" and t.mind.asked[2] == "three"
    assert "- mine" in t.mind.asked[1] and t.mind.asked[1].endswith("two")


def test_an_ai_that_only_plans_keeps_notes_in_its_last_words(said):
    async def go():
        t = talk.Talk({"app": "Mail", "ai": "chatgpt", "memory": True, "notes": ["Mia is Mia K."]})
        plans, kept = [], []

        class Plans(talk.Planner):
            async def plan(self, text):
                plans.append(text)
                return "Done that. REMEMBER: Leo is Leo B."

        async def remember(add, drop=""):
            kept.append((add, drop))
            return "" if add != "bad" else "no"

        t.remember = remember
        assert await Plans(None, talk=t).ask("remember who Leo is") == "Done that. Leo is Leo B."
        assert kept == [("Leo is Leo B.", "")] and "- Mia is Mia K." in plans[0]

    asyncio.run(go())


def test_the_arrow_comes_with_a_request_and_a_check_mark_only_for_an_answer(monkeypatch, said):
    class Client:
        returncode = None

        class stdin:  # noqa: N801
            wrote = b""

            @classmethod
            def write(cls, b):
                cls.wrote += b

    def session(arrow):
        t = talk.Talk({"app": "Mail", "arrow": arrow})
        t.hands, t.mind, t.client = Hands(), Mind(), Client()
        t.mind.slow.add("wait")
        Client.stdin.wrote = b""
        return t

    drive(session("#4C8DFF"), {"do": "ask", "text": "press it"})
    assert Client.stdin.wrote == b"busy\ndone\n"
    drive(session("#4C8DFF"), {"do": "ask", "text": "wait"}, {"do": "stop"})
    assert Client.stdin.wrote == b"busy\nrest\n", "stopped is not done"
    for none in (None, "", "blue", "#4C8DF", "#4C8DFF --never x", 5):
        t = session(none)
        drive(t, {"do": "ask", "text": "press it"})
        assert not t.arrow and Client.stdin.wrote == b"", none

    async def argv_of(arrow):
        t, argv = session(arrow), []

        async def part(*a, **kw):
            argv.extend(a)
            raise RuntimeError("enough")

        t.part, t.port = part, 1
        monkeypatch.setattr(talk, "client_exe", lambda: "client.exe")
        with pytest.raises(RuntimeError, match="enough"):
            await t.start_client()
        return argv

    t = session(None)
    t.free = True
    drive(t, {"do": "ask", "text": "press it"})
    assert Client.stdin.wrote == b"busy\ndone\n", "the mouse goes back to the user when it is over"
    argv = asyncio.run(argv_of("#4C8DFF"))
    assert argv[argv.index("--arrow") + 1] == "#4C8DFF"
    assert "--arrow" not in asyncio.run(argv_of(None))


def test_the_whole_screen_is_one_session_whatever_is_in_front(monkeypatch, said):
    setup = {"app": "", "switch": True, "whole": True, "free": True, "hands_off": ["SpaleVoice"], "never": ["KeePass"]}
    setup["reserved"] = ["Control+T"]
    assert not talk.Talk({**setup, "whole": False}).free, "what it cannot see it does not use"
    assert not talk.Talk({**setup, "limits": {"pictures": False}}).free
    text = talk.guide("Mail", limits.parse("{}"), switch=True, whole=True, free=True, reserved=["Control+K"])
    assert "real mouse and keyboard" in text and "Mail is in front now" in text and "refused, use a menu or button instead: Control+K." in text
    assert "in the background" not in text and "one app at a time" not in text

    class Seen(Hands):
        seq = 0

        async def call(self, op, **args):
            await super().call(op, **args)
            self.seq += op == "observe"
            return dict(seq=self.seq, elements=["#1"])

    async def go():
        t = talk.Talk(setup)
        t.hands, t.client, started = Seen(), object(), []
        argv = []

        async def part(*a, **kw):
            argv.extend(a)
            raise RuntimeError("enough")

        t.part, t.port = part, 1
        monkeypatch.setattr(talk, "client_exe", lambda: "client.exe")
        with pytest.raises(RuntimeError, match="enough"):
            await t.start_client()
        assert "--free" in argv and "--private" not in argv and "--mode" not in argv
        assert argv[argv.index("--reserved") + 1] == "Control+T"
        assert argv[argv.index("--hands-off") + 1] == "SpaleVoice" and argv[argv.index("--never") + 1] == "KeePass"

        async def again():
            started.append(1)

        t.start_client = t.end_client = again
        await t.move("EXCEL")
        assert t.app == "EXCEL" and not started, "the client stays, it has the screen"
        assert await t.follow("EXCEL") == "" and "WINWORD is in front" in await t.follow("WINWORD")
        assert "kept from you" in await t.follow("") and not started

        # An AI that only plans acts in drive mode, and is not asked for an app first.
        mind, plans = talk.Planner(t.hands, "", t), []

        async def plan(text):
            plans.append(text)
            return "Done."

        mind.plan = plan
        assert await mind.carry_out("open the settings") == "Done." and "whole screen" in plans[0]

    asyncio.run(go())


def test_the_volume_is_changed_without_a_window(monkeypatch, said):
    from freefall import sound

    heard = []

    def change(to=None, by=0, mute=None):
        heard.append((to, by, mute))
        return 40, bool(mute)

    monkeypatch.setattr(sound, "there", lambda: True)
    monkeypatch.setattr(sound, "change", change)
    assert "freefall_volume" in talk.guide("Mail", limits.parse("{}"))
    notes = iter(["It is louder. VOLUME: +10", "Done. VOLUME: 40%.", "Muted. VOLUME: mute", "I wrote it.", "VOLUME: -5"])

    class Plans(talk.Planner):
        async def plan(self, text):
            return next(notes)

    async def go():
        t = talk.Talk({"app": "Mail", "ai": "chatgpt"})
        mind = Plans(None, talk=t)
        assert [await mind.ask("x") for _ in range(5)] == ["It is louder. 40%", "Done. 40%", "Muted.", "I wrote it.", "40%"]
        # Each time it is read first, for the AI to know.
        assert [h for h in heard if h != (None, 0, None)] == [(None, 10, None), (40, 0, None), (None, 0, True), (None, -5, None)]
        # Claude Code asks for it through the door, also with no app open.
        t.token, t.app = "right", ""
        door = await asyncio.start_server(t.serve_tool, "127.0.0.1", 0)

        async def order(**o):
            r, w = await asyncio.open_connection(*door.sockets[0].getsockname())
            w.write(json.dumps(dict(token="right", **o)).encode() + b"\n")
            got = json.loads(await r.read())
            w.close()
            return got

        assert await order(volume=dict(by=10)) == dict(ok=True, say="The volume is 40% now.")
        assert (await order(volume=dict(mute=True)))["say"].endswith("and muted.")
        monkeypatch.setattr(sound, "change", lambda *a: (_ for _ in ()).throw(OSError("no device")))
        assert (await order(volume=dict(by=10)))["ok"] is False
        door.close()

    asyncio.run(go())
    # Looking is not doing: the pill says so only when something changes.
    assert [e["event"] for e in said] == ["doing"] * 7


def test_the_tool_server_offers_only_what_the_session_has(monkeypatch):
    from freefall import mcp

    def tools():
        return {x.name for x in asyncio.run(mcp.build(object()).list_tools())}

    assert not {"freefall_use_app", "freefall_remember"} & tools()
    monkeypatch.setenv("FREEFALL_TALK", "1:x")
    monkeypatch.setenv("FREEFALL_TALK_TOOLS", "memory")
    assert {"freefall_remember", "freefall_forget"} <= tools() and "freefall_use_app" not in tools()
    monkeypatch.setenv("FREEFALL_TALK_TOOLS", "app,memory")
    assert {"freefall_remember", "freefall_use_app"} <= tools()
