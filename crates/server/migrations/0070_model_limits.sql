-- How much one person may ask one shared model. Most have no row, and share the server's places as
-- everyone does. Someone without access can have one too, so that it counts once they get it back.
CREATE TABLE model_limits (
    model_id uuid NOT NULL REFERENCES shared_models ON DELETE CASCADE,
    user_id uuid NOT NULL REFERENCES users ON DELETE CASCADE,
    at_once integer CHECK (at_once > 0),
    per_minute integer CHECK (per_minute > 0),
    CHECK (num_nonnulls(at_once, per_minute) > 0),
    PRIMARY KEY (model_id, user_id)
);

CREATE INDEX model_limits_user ON model_limits (user_id);
