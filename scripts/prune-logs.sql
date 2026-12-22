-- 默认不删除；执行者须在同一会话显式设置 @log_retention_before。
-- 每次最多删除 1000 条，避免一次大事务；重复执行直到 deleted_rows 为 0。
SET @log_retention_before = COALESCE(@log_retention_before, NULL);
DELETE FROM sys_log
WHERE @log_retention_before IS NOT NULL AND create_at < @log_retention_before
ORDER BY create_at, id
LIMIT 1000;
SELECT ROW_COUNT() AS deleted_rows;
