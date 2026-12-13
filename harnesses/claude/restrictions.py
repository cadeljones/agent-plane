import ctypes
import os
import socket


LIBC = ctypes.CDLL(None, use_errno=True)
LIBC.syscall.restype = ctypes.c_long
LANDLOCK_CREATE_RULESET = 444
LANDLOCK_ADD_RULE = 445
LANDLOCK_RESTRICT_SELF = 446
LANDLOCK_CREATE_RULESET_VERSION = 1
LANDLOCK_RULE_PATH_BENEATH = 1
LANDLOCK_RULE_NET_PORT = 2
PR_SET_PDEATHSIG = 1
PR_SET_NO_NEW_PRIVS = 38

EXECUTE = 1 << 0
WRITE_FILE = 1 << 1
READ_FILE = 1 << 2
READ_DIR = 1 << 3
REMOVE_DIR = 1 << 4
REMOVE_FILE = 1 << 5
MAKE_DIR = 1 << 7
MAKE_REG = 1 << 8
REFER = 1 << 13
TRUNCATE = 1 << 14
CONNECT_TCP = 1 << 1
BIND_TCP = 1 << 0


class Ruleset(ctypes.Structure):
    _fields_ = [("fs", ctypes.c_uint64), ("net", ctypes.c_uint64)]


class PathRule(ctypes.Structure):
    _pack_ = 1
    _fields_ = [("access", ctypes.c_uint64), ("fd", ctypes.c_int32)]


class PortRule(ctypes.Structure):
    _fields_ = [("access", ctypes.c_uint64), ("port", ctypes.c_uint64)]


def checked(result):
    if result < 0:
        error = ctypes.get_errno()
        raise OSError(error, os.strerror(error))
    return result


def require_loopback():
    if {name for _, name in socket.if_nameindex()} != {"lo"}:
        raise ValueError("Claude requires a network namespace with only loopback")


def confine(claude, work, data, ports):
    if not os.statvfs(data).f_flag & os.ST_NOEXEC:
        raise ValueError("Claude requires /data mounted noexec")
    abi = checked(LIBC.syscall(LANDLOCK_CREATE_RULESET, None, 0, LANDLOCK_CREATE_RULESET_VERSION))
    if abi < 4:
        raise ValueError("Claude requires Linux Landlock ABI 4 or newer")
    attributes = Ruleset((1 << 15) - 1, CONNECT_TCP | BIND_TCP)
    ruleset = checked(LIBC.syscall(LANDLOCK_CREATE_RULESET, ctypes.byref(attributes), ctypes.sizeof(attributes), 0))
    try:
        def allow_path(path, access):
            fd = os.open(path, os.O_PATH | os.O_CLOEXEC)
            try:
                rule = PathRule(access, fd)
                checked(LIBC.syscall(LANDLOCK_ADD_RULE, ruleset, LANDLOCK_RULE_PATH_BENEATH, ctypes.byref(rule), 0))
            finally:
                os.close(fd)

        allow_path(claude, EXECUTE | READ_FILE)
        loader = {"aarch64": "/lib/ld-linux-aarch64.so.1", "x86_64": "/lib64/ld-linux-x86-64.so.2"}[os.uname().machine]
        allow_path(loader, EXECUTE | READ_FILE)
        allow_path(work, READ_DIR)
        allow_path(data, READ_FILE | READ_DIR | WRITE_FILE | REMOVE_DIR | REMOVE_FILE | MAKE_DIR | MAKE_REG | REFER | TRUNCATE)
        allow_path("/usr/lib", READ_FILE | READ_DIR)
        for path in ("/etc/passwd", "/etc/localtime", "/dev/urandom"):
            allow_path(path, READ_FILE)
        for path in ("/dev/null", "/dev/tty"):
            allow_path(path, READ_FILE | WRITE_FILE)
        for port in set(ports):
            rule = PortRule(CONNECT_TCP, port)
            checked(LIBC.syscall(LANDLOCK_ADD_RULE, ruleset, LANDLOCK_RULE_NET_PORT, ctypes.byref(rule), 0))
        checked(LIBC.prctl(PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0))
        checked(LIBC.syscall(LANDLOCK_RESTRICT_SELF, ruleset, 0))
    finally:
        os.close(ruleset)
