-- The tables that the user chose for a source. NULL lists every table.

ALTER TABLE sources ADD COLUMN table_selection jsonb;
