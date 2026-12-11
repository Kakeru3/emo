-- Trusted operator's expected digest obtained from the selected artifact.
INSERT INTO emo_annotation.targets(agent_id,branch_id,run_id,revision,digest)
VALUES (:'agent',:'branch',:'run',:'rev'::bigint,:'digest');
