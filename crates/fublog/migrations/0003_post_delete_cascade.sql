-- Deleting a post also deletes its tag assignments and attachments.
-- The foreign keys are looked up by column (not by name), so this also works for databases
-- created by the TypeScript version, whatever their constraint names are.
DO $$
DECLARE
    fk RECORD;
BEGIN
    FOR fk IN
        SELECT c.conname, c.conrelid::regclass AS tbl
        FROM pg_constraint c
        JOIN pg_attribute a ON a.attrelid = c.conrelid AND a.attnum = ANY (c.conkey)
        WHERE c.contype = 'f'
          AND c.confrelid = 'post'::regclass
          AND c.conrelid IN ('post_tag'::regclass, 'attachment'::regclass)
          AND a.attname = 'post_id'
    LOOP
        EXECUTE format('ALTER TABLE %s DROP CONSTRAINT %I', fk.tbl, fk.conname);
    END LOOP;
END $$;

ALTER TABLE post_tag
    ADD CONSTRAINT post_tag_post_fk FOREIGN KEY (post_id) REFERENCES post (id) ON DELETE CASCADE;
ALTER TABLE attachment
    ADD CONSTRAINT attachment_post_fk FOREIGN KEY (post_id) REFERENCES post (id) ON DELETE CASCADE;
