-- Per-turn labels for the diff view: the prompt that started the turn and its diff stats.
ALTER TABLE turns ADD COLUMN prompt TEXT;
ALTER TABLE turns ADD COLUMN stat_files INTEGER;
ALTER TABLE turns ADD COLUMN stat_additions INTEGER;
ALTER TABLE turns ADD COLUMN stat_deletions INTEGER;
