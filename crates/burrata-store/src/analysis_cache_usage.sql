CREATE TABLE IF NOT EXISTS analysis_cache_usage(
    protected INTEGER PRIMARY KEY, bytes INTEGER NOT NULL, records INTEGER NOT NULL
);
CREATE TRIGGER IF NOT EXISTS analysis_usage_insert AFTER INSERT ON analysis_cache_records BEGIN
    UPDATE analysis_cache_usage SET bytes=bytes+NEW.payload_bytes, records=records+1 WHERE protected=NEW.protected;
END;
CREATE TRIGGER IF NOT EXISTS analysis_usage_delete AFTER DELETE ON analysis_cache_records BEGIN
    UPDATE analysis_cache_usage SET bytes=bytes-OLD.payload_bytes, records=records-1 WHERE protected=OLD.protected;
END;
CREATE TRIGGER IF NOT EXISTS analysis_usage_change AFTER UPDATE OF payload_bytes,protected ON analysis_cache_records BEGIN
    UPDATE analysis_cache_usage SET bytes=bytes-OLD.payload_bytes, records=records-1 WHERE protected=OLD.protected;
    UPDATE analysis_cache_usage SET bytes=bytes+NEW.payload_bytes, records=records+1 WHERE protected=NEW.protected;
END;

-- Only revisit a key when its ownership changes.
CREATE TRIGGER IF NOT EXISTS analysis_ref_added AFTER INSERT ON analysis_cache_record_refs BEGIN
    UPDATE analysis_cache_records SET protected=1 WHERE namespace=NEW.namespace AND cache_key=NEW.cache_key AND protected=0;
END;
CREATE TRIGGER IF NOT EXISTS analysis_ref_removed AFTER DELETE ON analysis_cache_record_refs BEGIN
    UPDATE analysis_cache_records SET protected=0 WHERE namespace=OLD.namespace AND cache_key=OLD.cache_key
        AND NOT EXISTS(SELECT 1 FROM analysis_cache_record_refs WHERE namespace=OLD.namespace AND cache_key=OLD.cache_key);
END;
CREATE TRIGGER IF NOT EXISTS analysis_listing_changed AFTER UPDATE OF in_library,id,recording_id ON catalog_listings
WHEN NEW.in_library<>1 OR NEW.id<>OLD.id OR NEW.recording_id<>OLD.id BEGIN
    DELETE FROM analysis_cache_record_refs WHERE recording_id=OLD.id;
END;
CREATE TRIGGER IF NOT EXISTS analysis_listing_removed AFTER DELETE ON catalog_listings BEGIN
    DELETE FROM analysis_cache_record_refs WHERE recording_id=OLD.id;
END;
