"""Writes the request bodies and the invoice ids the benchmark uses, into bench/payloads/.
The ids and totals follow the same rules as seed.sql, so no database is needed to make them."""

import hashlib
import json
import os


def invoice_id(g):
    h = hashlib.md5(f"invoice-{g}".encode()).hexdigest()
    return f"{h[:8]}-{h[8:12]}-{h[12:16]}-{h[16:20]}-{h[20:]}"


def total_of(g):
    reduced = standard = 0
    for p in (1, 2, 3):
        quantity = ((g + p) % 5) + 1
        unit_price = 100 * (((g * p) % 20) + 1)
        amount = quantity * unit_price
        if (g + p) % 2 == 0:
            reduced += amount
        else:
            standard += amount
    return reduced + standard + reduced * 8 // 100 + standard * 10 // 100


out = os.path.join(os.path.dirname(os.path.abspath(__file__)), "payloads")
os.makedirs(out, exist_ok=True)

# W3: the invoice that POST /invoices creates over and over.
create = {
    "vendor": "Example Supplies",
    "issue_date": "2026-11-01",
    "due_date": "2026-11-30",
    "items": [
        {"description": "Rice", "quantity": 2, "unit_price": 540, "tax_rate": 8},
        {"description": "Paper", "quantity": 1, "unit_price": 1000, "tax_rate": 10},
        {"description": "Pens", "quantity": 3, "unit_price": 150, "tax_rate": 10},
    ],
}
with open(os.path.join(out, "create.json"), "w") as f:
    json.dump(create, f)

# W4: 100 payments of the totals of seeded invoices, and 10 that match nothing.
transactions = []
for k in range(1, 101):
    g = (k * 97) % 10000 + 1
    transactions.append(
        {"id": f"t{k}", "date": "2026-11-30", "amount": total_of(g), "payer": f"Vendor {g % 50}"}
    )
for k in range(101, 111):
    transactions.append({"id": f"t{k}", "date": "2026-11-30", "amount": 1, "payer": "Nobody"})
with open(os.path.join(out, "reconcile.json"), "w") as f:
    json.dump({"transactions": transactions}, f)

# W1: 20 ids spread over the seeded invoices, one per line.
with open(os.path.join(out, "ids.txt"), "w") as f:
    for k in range(20):
        f.write(invoice_id(1 + k * 499) + "\n")
print("wrote", out)
