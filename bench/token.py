"""Prints a JWT (HS256, role admin, valid for a day) for the auth variant of the benchmark.
Usage: JWT_SECRET=... python3 bench/token.py
The secret is a throwaway value for the benchmark only."""

import base64
import hashlib
import hmac
import json
import os
import time


def b64(data):
    return base64.urlsafe_b64encode(data).rstrip(b"=")


secret = os.environ["JWT_SECRET"].encode()
head = b64(json.dumps({"alg": "HS256", "typ": "JWT"}, separators=(",", ":")).encode())
body = b64(json.dumps({"sub": "bench", "role": "admin", "exp": int(time.time()) + 86400}, separators=(",", ":")).encode())
signature = b64(hmac.new(secret, head + b"." + body, hashlib.sha256).digest())
print((head + b"." + body + b"." + signature).decode())
