#!/usr/bin/env python3
"""No credentials: verify private helper guard, invalid handshake, and parent EOF cleanup.
Contacts X once. Only after explicit approval:
python src/login_smoke.py target/release/tapeur --allow-live-x
"""
import subprocess
import sys
import time

if len(sys.argv) != 3 or sys.argv[2] != "--allow-live-x":
    sys.exit("Live X test disabled. Obtain user approval before passing --allow-live-x.")
binary = sys.argv[1]
refused = subprocess.run([binary, "--login-helper"], stdin=subprocess.DEVNULL,
                         stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, timeout=5)
assert refused.returncode == 2 and refused.stdout == b""
refused = subprocess.run([binary, "--login-helper"], input=b"invalid-protocol\n",
                         stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, timeout=5)
assert refused.returncode == 2 and refused.stdout == b""
helper = subprocess.Popen([binary, "--login-helper"], stdin=subprocess.PIPE,
                          stdout=subprocess.PIPE, stderr=subprocess.DEVNULL)
try:
    helper.stdin.write(b"tapeur-login-v1\n")
    helper.stdin.flush()
    time.sleep(3)
    assert helper.poll() is None, "Login helper did not stay open"
    helper.stdin.close()
    assert helper.wait(timeout=5) == 0, "Parent EOF did not close the helper"
    assert helper.stdout.read() == b"", "Unauthenticated helper emitted a session"
finally:
    if helper.poll() is None:
        helper.kill()
        helper.wait()
print("PASS: invocation guard, handshake rejection, parent EOF cleanup; no session emitted")
