ALTER TABLE users
    ADD COLUMN display_name text CHECK (display_name IS NULL OR char_length(display_name) BETWEEN 1 AND 80),
    -- NULL: not chosen yet. The web app then saves the choice made in the browser.
    ADD COLUMN language text CHECK (language IN ('en', 'vi')),
    ADD COLUMN theme text CHECK (theme IN ('system', 'light', 'dark'));
