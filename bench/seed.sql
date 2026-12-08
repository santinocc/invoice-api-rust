-- 10,000 invoices with 3 items each, the same every time (no random values, so the same ids too).
-- Totals follow the service's rule: tax is rounded down once per rate.
CREATE TEMP TABLE gen AS
SELECT g,
       md5('invoice-' || g)::uuid AS id,
       'Vendor ' || (g % 50) AS vendor,
       DATE '2026-01-01' + (g % 300) AS issue_date
FROM generate_series(1, 10000) AS g;

CREATE TEMP TABLE gen_items AS
SELECT g,
       p AS position,
       'Item ' || p AS description,
       ((g + p) % 5) + 1 AS quantity,
       (100 * (((g * p) % 20) + 1))::bigint AS unit_price,
       (CASE WHEN (g + p) % 2 = 0 THEN 8 ELSE 10 END)::smallint AS tax_rate
FROM gen, generate_series(1, 3) AS p;

INSERT INTO invoices (id, vendor, issue_date, due_date, subtotal, tax, total)
SELECT gen.id, gen.vendor, gen.issue_date, gen.issue_date + (gen.g % 60),
       t.reduced + t.standard,
       t.reduced * 8 / 100 + t.standard * 10 / 100,
       t.reduced + t.standard + t.reduced * 8 / 100 + t.standard * 10 / 100
FROM gen
JOIN (
    SELECT g,
           SUM(CASE WHEN tax_rate = 8 THEN quantity * unit_price ELSE 0 END) AS reduced,
           SUM(CASE WHEN tax_rate = 10 THEN quantity * unit_price ELSE 0 END) AS standard
    FROM gen_items
    GROUP BY g
) AS t USING (g);

INSERT INTO invoice_items (invoice_id, position, description, quantity, unit_price, tax_rate)
SELECT gen.id, gi.position, gi.description, gi.quantity, gi.unit_price, gi.tax_rate
FROM gen_items AS gi
JOIN gen USING (g);

ANALYZE;
