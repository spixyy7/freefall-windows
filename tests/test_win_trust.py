"""Who may replace the Codex CLI on Windows (freefall/_win_trust.py)."""

import subprocess
import sys
from pathlib import PureWindowsPath

import pytest

from freefall import _win_trust as wt
from freefall.providers import chatgpt

ME = "S-1-5-21-1-2-3-1001"
SYSTEM, ADMINS = "S-1-5-18", "S-1-5-32-544"
EVERYONE, USERS = "S-1-1-0", "S-1-5-32-545"
FULL, READ = 0x1F01FF, 0x1200A9
GOOD = [(wt.ALLOW, 0, FULL, SYSTEM), (wt.ALLOW, 0, FULL, ADMINS), (wt.ALLOW, 0, FULL, ME)]

windows_only = pytest.mark.skipif(sys.platform != "win32", reason="reads real Windows access lists")


def test_only_the_user_and_the_system_may_write():
    assert wt.only_trusted_can_write(ME, GOOD, ME)
    assert wt.only_trusted_can_write(SYSTEM, [*GOOD, (wt.ALLOW, 0, READ, USERS)], ME)
    assert wt.only_trusted_can_write(ME, [*GOOD, (wt.ALLOW, 0, FULL, wt.OWNER_RIGHTS)], ME)


def test_another_owner_or_a_null_access_list_is_refused():
    assert not wt.only_trusted_can_write("S-1-5-21-1-2-3-1002", GOOD, ME)
    assert not wt.only_trusted_can_write(ME, None, ME)


@pytest.mark.parametrize("right", [0x2, 0x4, 0x40, 0x10000, 0x40000, 0x80000, 0x10000000, 0x40000000])
def test_every_write_right_for_others_is_refused(right):
    assert not wt.only_trusted_can_write(ME, [*GOOD, (wt.ALLOW, 0, right, EVERYONE)], ME)


def test_entries_for_children_pass_and_unknown_kinds_are_refused():
    assert wt.only_trusted_can_write(ME, [*GOOD, (wt.ALLOW, wt.INHERIT_ONLY, FULL, USERS)], ME)
    assert wt.only_trusted_can_write(ME, [(wt.DENY, 0, FULL, EVERYONE), *GOOD], ME)
    assert not wt.only_trusted_can_write(ME, [*GOOD, (9, 0, READ, USERS)], ME)


def test_parents_stop_at_home_and_below_the_drive_root():
    home = PureWindowsPath("C:/Users/me")
    assert wt.parents(home / "a/b", home) == [home / "a/b", home / "a", home]
    assert wt.parents(PureWindowsPath("C:/Program Files/X"), home) == [
        PureWindowsPath("C:/Program Files/X"),
        PureWindowsPath("C:/Program Files"),
    ]


@windows_only
def test_a_real_program_others_can_replace_is_refused(tmp_path, monkeypatch):
    home = tmp_path / "home"
    folder = home / "AppData/Local/Programs/OpenAI/Codex/bin"
    folder.mkdir(parents=True)
    # The temp folder can inherit entries for other accounts: start clean.
    me = wt.read_security(home)[2]
    grants = [f"*{sid}:(OI)(CI)F" for sid in (me, SYSTEM, ADMINS)]
    subprocess.run(["icacls", str(home), "/inheritance:r", "/grant:r", *grants], check=True, capture_output=True)
    monkeypatch.setattr(chatgpt.Path, "home", lambda: home)
    exe, script = folder / "codex.exe", folder / "codex.cmd"
    exe.write_bytes(b"MZ")
    script.write_text("@echo off\n")

    def find():
        return chatgpt.find_codex(None, env={"PATH": ""}, home=home)

    assert find() == str(exe)
    assert chatgpt.trusted_executable(script) is None  # cmd.exe would read the arguments again
    for target in (exe, folder, folder.parent.parent):
        subprocess.run(["icacls", str(target), "/grant", f"*{EVERYONE}:W"], check=True, capture_output=True)
        assert find() is None, target
        subprocess.run(["icacls", str(target), "/remove", f"*{EVERYONE}"], check=True, capture_output=True)
        assert find() == str(exe)
