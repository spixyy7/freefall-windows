"""`freefall mcp` for one shared app: its controls are listed, and without the
app nothing else of the screen is ever captured."""

import asyncio
from types import SimpleNamespace

import pytest

from freefall import mcp
from freefall.config import Config
from freefall.server.session import Session

TABLE = {
    "table": "t1",
    "frame_seq": 1,
    "frame": [200, 100],
    "elements": [{"n": 1, "role": "button", "title": "Save", "x": 10, "y": 10, "w": 40, "h": 20}],
}


def test_without_the_app_nothing_is_captured(tmp_path, monkeypatch):
    def no_session(*_):
        raise AssertionError("a local session captures the whole screen")

    monkeypatch.setattr(mcp, "socket_path", lambda port: tmp_path / "nobody")
    monkeypatch.setattr(mcp, "Session", no_session)
    monkeypatch.setenv("FREEFALL_MCP_APP_ONLY", "1")
    for op in ("observe", "tasks"):
        with pytest.raises(ValueError, match="no app is connected"):
            asyncio.run(mcp.Bridge().call(op))


@pytest.mark.parametrize("app", ["Notes", None])
def test_observe_lists_the_shared_apps_controls(tmp_path, app):
    async def run():
        s = Session(Config(provider="fake:demo", decider="local", data_dir=str(tmp_path)), SimpleNamespace())
        frame = SimpleNamespace(b64=lambda: "jpeg", seq=1, width=200, height=100)

        async def first(timeout=5):
            return frame

        s.ring = SimpleNamespace(wait_first=first, newest=lambda: frame)
        s.target_app = app
        s.elements.receive(TABLE)
        try:
            return await s.call("observe")
        finally:
            s.tasks.close()

    seen = asyncio.run(run())
    assert seen.get("elements") == (['#1 button "Save" @30,20'] if app else None)
