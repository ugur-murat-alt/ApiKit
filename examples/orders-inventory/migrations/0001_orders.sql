-- Explicit migration only. Every tenant-owned relation has a composite key/FK.
-- The caller selects a reviewed schema through connection options/search_path.
CREATE TABLE tenants (
    id text PRIMARY KEY CHECK (length(id) BETWEEN 1 AND 128)
);

CREATE TABLE products (
    tenant_id text NOT NULL REFERENCES tenants(id),
    id text COLLATE "C" NOT NULL CHECK (id ~ '^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$'),
    name text NOT NULL CHECK (length(name) BETWEEN 1 AND 100),
    price_minor integer NOT NULL CHECK (price_minor BETWEEN 1 AND 1000000),
    available integer NOT NULL CHECK (available BETWEEN 0 AND 1000000),
    PRIMARY KEY (tenant_id, id)
);
CREATE INDEX products_price_id ON products (tenant_id, price_minor, id);

CREATE TABLE orders (
    tenant_id text NOT NULL REFERENCES tenants(id),
    id text COLLATE "C" NOT NULL CHECK (id ~ '^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$'),
    principal_id text NOT NULL CHECK (length(principal_id) BETWEEN 1 AND 256),
    request_key text NOT NULL CHECK (length(request_key) BETWEEN 1 AND 128),
    canonical_request text NOT NULL CHECK (length(canonical_request) BETWEEN 1 AND 8192),
    status text NOT NULL CHECK (status IN ('pending', 'confirmed')),
    total_minor integer NOT NULL CHECK (total_minor >= 0),
    created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    PRIMARY KEY (tenant_id, id),
    UNIQUE (tenant_id, principal_id, request_key),
    CHECK (status = 'pending' OR total_minor > 0)
);

CREATE TABLE order_lines (
    tenant_id text NOT NULL,
    order_id text COLLATE "C" NOT NULL,
    product_id text COLLATE "C" NOT NULL,
    quantity integer NOT NULL CHECK (quantity BETWEEN 1 AND 1000),
    unit_price_minor integer NOT NULL CHECK (unit_price_minor BETWEEN 1 AND 1000000),
    PRIMARY KEY (tenant_id, order_id, product_id),
    FOREIGN KEY (tenant_id, order_id) REFERENCES orders(tenant_id, id),
    FOREIGN KEY (tenant_id, product_id) REFERENCES products(tenant_id, id)
);

CREATE TABLE audit_records (
    tenant_id text NOT NULL REFERENCES tenants(id),
    id text COLLATE "C" NOT NULL CHECK (id ~ '^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$'),
    principal_id text NOT NULL CHECK (length(principal_id) BETWEEN 1 AND 256),
    action text NOT NULL CHECK (action IN ('order.created', 'inventory.adjusted')),
    resource_id text NOT NULL,
    record jsonb NOT NULL CHECK (jsonb_typeof(record) = 'object'),
    created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    PRIMARY KEY (tenant_id, id)
);
