"""A client the user gave the whole screen: its tables count only with consent."""

import asyncio

import pytest

from freefall.config import load_config
from freefall.safety.limits import Limits
from freefall.server.session import Session

from brain_host import as_brain_host
from test_elements import client, payload
from test_server import HEADER, frame, send, until
from test_gate_round3 import DELETE, FIELD, SEARCH, STATE, lag, run

CREATE = {
    "client": "freefall-windows/0.1",
    "displays": [{"id": 1, "width_pt": 1280, "height_pt": 800, "scale": 1, "origin": [0, 0]}],
    "modes": ["dry-run", "drive"],
    "mode": "drive",
    "capabilities": ["ax.query", "ax.elements", "ax.front"],
    "drive_consent": True,
    "platform": "windows",
}


def session(allowed):
    cfg = load_config()
    cfg.drive_allowed, cfg.provider = allowed, "fake:demo"
    s = Session(cfg)
    s.local = False

    async def emit(*a, **kw):
        pass

    s.emit = emit
    return s


def test_tables_of_the_app_in_front_need_the_users_consent():
    async def go():
        s = session(True)
        await s.create(CREATE)
        assert s.consent and s.lists_elements and s.target_app is None and not s.private_capture
        # The same client without a word about the app in front, as before.
        s = session(True)
        await s.create({**CREATE, "capabilities": ["ax.elements"]})
        assert not s.lists_elements
        # The brain was not started for this: no drive, and so no tables.
        s = session(False)
        with pytest.raises(ValueError, match="consent"):
            await s.create(CREATE)
        assert not s.lists_elements

    asyncio.run(go())


# ------------------------------------------------ the control the keyboard goes to
def tells_focus(monkeypatch, focus):
    """A client that reports the focus of whatever is in front after each line."""
    lag(monkeypatch, 0.02)
    monkeypatch.setattr("freefall.server.dispatch.FOCUS_WAIT_S", 0.4)
    monkeypatch.setattr(Session, "names_focus", property(lambda self: True))

    async def report(ws, c, ran):
        await asyncio.sleep(0.06)
        if focus:
            await send(ws, "client.state", **STATE, ax_focus=dict(focus, after_cmd=c["cmd_id"]))

    return report


SEARCHES = 'press cmd+l\ntype "lo-fi beats"\npress return\ndone "x"\n'


def test_a_shortcut_opens_a_field_and_the_next_lines_wait_for_its_name(monkeypatch):
    ran, asked = run(monkeypatch, [SEARCH], [SEARCHES], on_cmd=tells_focus(monkeypatch, FIELD))
    assert asked == [] and ran[:3] == ["press cmd+l", 'type "lo-fi beats"', "press return"]


def test_a_shortcut_that_lands_on_a_risky_button_still_asks(monkeypatch):
    report = tells_focus(monkeypatch, dict(role="button", title=DELETE["title"]))
    ran, asked = run(monkeypatch, [SEARCH], ['press down\npress return\ndone "x"\n'], on_cmd=report)
    assert asked == ['press return (button "Delete selected")'] and "press return" not in ran


def test_without_a_word_about_the_focus_the_user_is_asked(monkeypatch):
    ran, asked = run(monkeypatch, [SEARCH], [SEARCHES], on_cmd=tells_focus(monkeypatch, None))
    assert asked[0] == 'type "lo-fi beats" (the focused element is unknown)' and len(ran) == 1


@pytest.mark.parametrize("keys, asks", [("cmd+a", False), ("delete", False), ("shift+home", False), ("cmd+w", True), ("tab", True)])
def test_editing_a_text_field_stays_in_it(monkeypatch, keys, asks):
    ran, asked = run(monkeypatch, [SEARCH], [f'type #3 "Jev"\npress {keys}\ntype "Bob Smith"\ndone "x"\n'])
    assert bool(asked) == asks and ('type "Bob Smith"' in ran) != asks


# ------------------------------------------------ what a direct caller (MCP) sees and clicks
async def picture(ws, seq, at):
    await ws.send(HEADER.pack(1, at, seq) + frame()[HEADER.size :])
    await send(ws, "media.frame.meta", seq=seq, display=7, captured=at)


async def ran(ws, at, line, error=None):
    """The next line the brain sends, answered as the client does."""
    c = (await until(ws, "computer.commands"))["cmds"][0]
    assert c["line"] == line
    r = dict(cmd_id=c["cmd_id"], at=at, ok=error is None, **({"error": error} if error else {}))
    await send(ws, "computer.command.results", results=[r])
    return c


def test_a_look_shows_what_the_last_line_did(monkeypatch):
    as_brain_host(monkeypatch, "windows")

    async def go():
        async with client(platform="windows") as (ws, s):
            work = asyncio.create_task(s.call("act", lines=["click 5 5"]))
            look = asyncio.create_task(s.call("observe"))  # asked for at once, as Claude does
            await ran(ws, 1.0, "click 5 5")
            await work
            await picture(ws, 18, 1.1)  # taken before the app can have reacted
            await asyncio.sleep(0.1)
            assert not look.done()
            await picture(ws, 19, 1.6)
            assert (await asyncio.wait_for(look, 1))["seq"] == 19
            assert (await asyncio.wait_for(s.call("observe"), 0.2))["seq"] == 19, "and no wait after that"

    asyncio.run(go())


def test_a_click_on_a_window_behind_is_sent_again_once_it_is_in_front(monkeypatch):
    as_brain_host(monkeypatch, "windows")

    async def go():
        async with client(platform="windows") as (ws, s):
            work = asyncio.create_task(s.call("act", lines=["click 12 52", 'type "Tom"']))
            first = await ran(ws, 1.0, "click 12 52", "came_to_front: that window was behind, and is in front now")
            await picture(ws, 18, 1.5)
            await send(ws, "ax.elements", **payload(SEARCH, seq=18))
            second = await ran(ws, 2.0, "click 12 52")
            assert first["frame_seq"] == 17 and second["frame_seq"] == 18
            await ran(ws, 2.1, 'type "Tom"')
            assert await work == ["click 12 52 (ok)", 'type "Tom" (ok)']

    asyncio.run(go())


def test_a_click_at_a_point_is_checked_by_the_name_of_what_is_there(monkeypatch):
    as_brain_host(monkeypatch, "windows")

    async def go():
        async with client(platform="windows") as (ws, s):
            await send(ws, "ax.elements", **payload(DELETE))
            await asyncio.sleep(0.05)
            work = asyncio.create_task(s.call("act", lines=["click 70 74"]))
            asked = await until(ws, "confirm.request")
            assert asked["summary"] == 'click 70 74 (button "Delete selected")'
            await send(ws, "confirm.reply", confirm_id=asked["confirm_id"], approved=False)
            assert "denied" in (await work)[0]
            # With a limit on deleting, the name is what it goes by: no question, and no click.
            s.limits = Limits(delete="never")
            result = await s.call("act", lines=["click 70 74"])
            assert "denied" in result[0] and s.refused

    asyncio.run(go())
