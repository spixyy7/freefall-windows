"""Who can replace a file on Windows: the counterpart of the POSIX owner and
mode check in providers/chatgpt.py. Reads the owner and the access list only.

Trusted: this user, SYSTEM, Administrators and TrustedInstaller. Anything that
cannot be read or is not understood is not trusted (fail closed).
"""

from __future__ import annotations

from pathlib import Path

SYSTEM_SIDS = frozenset(
    {
        "S-1-5-18",  # SYSTEM
        "S-1-5-32-544",  # Administrators
        "S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464",  # TrustedInstaller
    }
)
OWNER_RIGHTS = "S-1-3-4"  # applies to the owner, who is checked first

ALLOW, DENY = 0, 1  # the plain ACE types; callback and object ACEs are refused
INHERIT_ONLY = 0x08

# Every right that lets somebody change or replace a file, or a folder's entries:
# write/add file, append/add folder, delete child, delete, change permissions,
# take ownership, generic all, generic write.
WRITE_RIGHTS = 0x2 | 0x4 | 0x40 | 0x10000 | 0x40000 | 0x80000 | 0x10000000 | 0x40000000


def only_trusted_can_write(owner: str, aces: list[tuple[int, int, int, str]] | None, me: str) -> bool:
    """`aces` are (type, flags, mask, SID); None is a null access list, which
    gives everyone full access."""
    trusted = SYSTEM_SIDS | {me}
    if owner not in trusted or aces is None:
        return False
    for kind, flags, mask, sid in aces:
        if kind == DENY:
            continue  # a deny never gives anyone access
        if kind != ALLOW:
            return False
        if flags & INHERIT_ONLY:
            continue  # for children, which are checked themselves
        if mask & WRITE_RIGHTS and sid not in trusted and sid != OWNER_RIGHTS:
            return False
    return True


def read_security(path: Path) -> tuple[str, list[tuple[int, int, int, str]] | None, str]:
    """(owner SID, access list, this user's SID). Raises when it cannot be read."""
    import win32api
    import win32con
    import win32security as ws

    token = ws.OpenProcessToken(win32api.GetCurrentProcess(), win32con.TOKEN_QUERY)
    me = ws.ConvertSidToStringSid(ws.GetTokenInformation(token, ws.TokenUser)[0])
    sd = ws.GetNamedSecurityInfo(
        str(path), ws.SE_FILE_OBJECT, ws.OWNER_SECURITY_INFORMATION | ws.DACL_SECURITY_INFORMATION
    )
    owner = ws.ConvertSidToStringSid(sd.GetSecurityDescriptorOwner())
    dacl = sd.GetSecurityDescriptorDacl()
    if dacl is None:
        return owner, None, me
    aces = []
    for i in range(dacl.GetAceCount()):
        ace = dacl.GetAce(i)
        (kind, flags), mask, sid = ace[0], ace[1], ace[-1]
        aces.append((kind, flags, mask, ws.ConvertSidToStringSid(sid)))
    return owner, aces, me


def safe_owner(path: Path) -> bool:
    try:
        owner, aces, me = read_security(path)
    except Exception:  # pywintypes.error, a missing pywin32, an entry we cannot parse
        return False
    return only_trusted_can_write(owner, aces, me)


def parents(folder: Path, home: Path) -> list[Path]:
    """`folder` and the folders above it, up to the home folder or just below
    the drive root: Windows lets every user add folders to C:\\ itself."""
    out = []
    for f in (folder, *folder.parents):
        if f.parent == f:
            break
        out.append(f)
        if f == home:
            break
    return out
