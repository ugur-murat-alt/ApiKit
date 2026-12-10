-- Disposable fixture snapshot only; no credentials, automatic migration or
-- public reset route. Available quantities are AFTER the historical seed order.
INSERT INTO tenants (id) VALUES ('tenant-a'), ('tenant-b');
INSERT INTO products (tenant_id, id, name, price_minor, available) VALUES
('tenant-a', '00000000-0000-4000-8000-000000000001', 'Widget', 100, 10),
('tenant-a', '00000000-0000-4000-8000-000000000002', 'Gadget', 200, 5),
('tenant-a', '00000000-0000-4000-8000-000000000003', 'Bolt', 100, 10),
('tenant-b', '00000000-0000-4000-8000-000000000001', 'B Widget', 100, 10),
('tenant-b', '00000000-0000-4000-8000-000000000002', 'B Gadget', 200, 5),
('tenant-b', '00000000-0000-4000-8000-000000000003', 'B Bolt', 100, 10);

INSERT INTO orders (tenant_id, id, principal_id, request_key, canonical_request, status, total_minor)
SELECT id, '00000000-0000-4000-8000-000000000100', 'fixture-seed', 'seed-order',
       '{"items":[{"product_id":"00000000-0000-4000-8000-000000000001","quantity":1}]}',
       'confirmed', 100 FROM tenants;
INSERT INTO order_lines (tenant_id, order_id, product_id, quantity, unit_price_minor)
SELECT id, '00000000-0000-4000-8000-000000000100', '00000000-0000-4000-8000-000000000001', 1, 100 FROM tenants;
INSERT INTO audit_records (tenant_id, id, principal_id, action, resource_id, record)
SELECT id, '00000000-0000-4000-8000-000000000200', 'fixture-seed', 'order.created',
       '00000000-0000-4000-8000-000000000100',
       '{"fixture":"historical-order","identifiers":"redacted"}'::jsonb FROM tenants;
