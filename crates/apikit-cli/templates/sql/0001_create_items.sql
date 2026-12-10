-- Explicit migration only. Resource startup never applies this file.
CREATE TABLE items (
    id INTEGER PRIMARY KEY,
    name TEXT NOT NULL
);
