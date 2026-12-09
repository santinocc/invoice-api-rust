"""Sends the same requests to the Go and the Rust service and compares the answers.
Speed numbers mean nothing if the two do different work, so this runs before any measurement.
Usage: python3 bench/check.py      (needs bench/setup.sh to have been run)"""

import json
import os
import subprocess
import sys
import time
import urllib.error
import urllib.parse
import urllib.request

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(HERE)
PORTS = {"go": 18080, "rust": 18081, "gopool": 18082, "gofixed": 18083}
COMPOSE = ["docker", "compose", "-f", os.path.join(HERE, "compose.yml")]
IDS = [line.strip() for line in open(os.path.join(HERE, "payloads", "ids.txt"))]
CREATE = open(os.path.join(HERE, "payloads", "create.json")).read()
RECONCILE = open(os.path.join(HERE, "payloads", "reconcile.json")).read()
NOBODY = "00000000-0000-0000-0000-000000000000"


def call(port, method, path, body=None):
    request = urllib.request.Request(
        f"http://127.0.0.1:{port}{path}",
        data=body.encode() if body is not None else None,
        method=method,
        headers={"Content-Type": "application/json"} if body is not None else {},
    )
    try:
        with urllib.request.urlopen(request, timeout=10) as response:
            status, raw = response.status, response.read().decode()
    except urllib.error.HTTPError as error:
        status, raw = error.code, error.read().decode()
    try:
        return status, json.loads(raw)
    except ValueError:
        return status, raw  # plain text, for example a rejected query string


def without_id(value):
    if isinstance(value, dict):
        return {k: without_id(v) for k, v in value.items() if k != "id"}
    return value


def cases(port):
    """The answers of one service, by the name of the request."""
    answers = {}

    def ask(name, method, path, body=None, forget_id=False):
        status, answer = call(port, method, path, body)
        answers[name] = (status, without_id(answer) if forget_id else answer)
        return answer

    ask("healthz", "GET", "/healthz")
    for i in (0, 7, 19):
        ask(f"read seeded invoice {i}", "GET", f"/invoices/{IDS[i]}")
    ask("read unknown id", "GET", f"/invoices/{NOBODY}")
    ask("read malformed id", "GET", "/invoices/not-a-uuid")
    page = ask("list first page", "GET", "/invoices?limit=20")
    cursor = page.get("next_cursor") if isinstance(page, dict) else None
    if cursor:
        ask("list second page", "GET", "/invoices?limit=20&cursor=" + urllib.parse.quote(cursor))
    ask("list one vendor", "GET", "/invoices?vendor=" + urllib.parse.quote("Vendor 7") + "&limit=5")
    ask("list due before", "GET", "/invoices?due_before=2026-02-01&limit=5")
    ask("list limit 0", "GET", "/invoices?limit=0")
    ask("list limit 101", "GET", "/invoices?limit=101")
    ask("list bad cursor", "GET", "/invoices?cursor=nonsense")
    created = ask("create invoice", "POST", "/invoices", CREATE, forget_id=True)
    new_id = call(port, "POST", "/invoices", CREATE)[1].get("id")
    ask("read created invoice", "GET", f"/invoices/{new_id}", forget_id=True)
    ask("create with bad json", "POST", "/invoices", "{not json")
    bad = json.loads(CREATE)
    bad["due_date"] = "2026-10-01"
    ask("create due before issue", "POST", "/invoices", json.dumps(bad))
    ask("reconcile", "POST", "/reconcile", RECONCILE)
    ask("reconcile no transactions", "POST", "/reconcile", '{"transactions": []}')
    ask("reconcile not json", "POST", "/reconcile", "nope")
    ask("reconcile id missing", "POST", "/reconcile",
        '{"transactions":[{"date":"2026-11-28","amount":1}]}')
    ask("reconcile amount zero", "POST", "/reconcile",
        '{"transactions":[{"id":"a","date":"2026-11-28","amount":0}]}')
    ask("reconcile duplicate id", "POST", "/reconcile",
        '{"transactions":[{"id":"a","date":"2026-11-28","amount":1},{"id":"a","date":"2026-11-28","amount":2}]}')
    ask("reconcile bad date", "POST", "/reconcile",
        '{"transactions":[{"id":"a","date":"yesterday","amount":1}]}')
    return answers


def run(service):
    subprocess.run([os.path.join(HERE, "reset.sh")], check=True)
    subprocess.run(COMPOSE + ["--profile", service, "up", "-d", "--force-recreate", service],
                   check=True, capture_output=True)
    port = PORTS[service]
    for _ in range(60):
        try:
            if call(port, "GET", "/healthz")[0] == 200:
                break
        except OSError:
            pass
        time.sleep(1)
    else:
        sys.exit(f"the {service} service did not start")
    try:
        return cases(port)
    finally:
        subprocess.run(COMPOSE + ["--profile", service, "stop", service], capture_output=True)


answers = {service: run(service) for service in ("go", "rust", "gopool", "gofixed")}
go = answers["go"]
different = 0
for other in ("rust", "gopool", "gofixed"):
    for name in go:
        if go[name] == answers[other].get(name):
            print(f"same       {name}  ({go[name][0]})  [{other}]")
        else:
            different += 1
            print(f"DIFFERENT  {name}  [{other}]")
            print("   go:  ", str(go[name])[:300])
            print(f"   {other}:", str(answers[other].get(name))[:300])
total = 3 * len(go)
print(f"\n{total - different} of {total} answers (Rust and the two Go variants, against Go) are the same")
sys.exit(1 if different else 0)
