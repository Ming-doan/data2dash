ALTER TABLE users
    ADD COLUMN display_name text CHECK (display_name IS NULL OR char_length(display_name) BETWEEN 1 AND 80),
    ADD COLUMN language text NOT NULL DEFAULT 'en' CHECK (language IN ('en', 'vi')),
    ADD COLUMN theme text NOT NULL DEFAULT 'system' CHECK (theme IN ('system', 'light', 'dark'));
