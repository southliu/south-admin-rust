-- 只添加缺失的日志分页索引；不更改字段、数据和已有索引。
-- 已有索引前导列匹配且排序方向一致时可反向扫描，避免换名字重复建索引。
SET @log_time_index_sql = IF(
    EXISTS (
        SELECT 1 FROM information_schema.statistics
        WHERE table_schema = DATABASE() AND table_name = 'sys_log'
          AND index_type = 'BTREE' AND is_visible = 'YES'
        GROUP BY index_name
        HAVING SUBSTRING_INDEX(GROUP_CONCAT(column_name ORDER BY seq_in_index), ',', 2) = 'create_at,id'
           AND MAX(CASE WHEN seq_in_index = 1 THEN collation END) = MAX(CASE WHEN seq_in_index = 2 THEN collation END)
           AND SUM(CASE WHEN seq_in_index <= 2 AND sub_part IS NOT NULL THEN 1 ELSE 0 END) = 0
    ),
    'SELECT 1',
    'ALTER TABLE sys_log ADD INDEX idx_sys_log_created_id (create_at, id), ALGORITHM=INPLACE, LOCK=NONE'
);
PREPARE log_time_index_stmt FROM @log_time_index_sql;
EXECUTE log_time_index_stmt;
DEALLOCATE PREPARE log_time_index_stmt;

SET @log_type_index_sql = IF(
    EXISTS (
        SELECT 1 FROM information_schema.statistics
        WHERE table_schema = DATABASE() AND table_name = 'sys_log'
          AND index_type = 'BTREE' AND is_visible = 'YES'
        GROUP BY index_name
        HAVING SUBSTRING_INDEX(GROUP_CONCAT(column_name ORDER BY seq_in_index), ',', 3) = 'type,create_at,id'
           AND MAX(CASE WHEN seq_in_index = 2 THEN collation END) = MAX(CASE WHEN seq_in_index = 3 THEN collation END)
           AND SUM(CASE WHEN seq_in_index <= 3 AND sub_part IS NOT NULL THEN 1 ELSE 0 END) = 0
    ),
    'SELECT 1',
    'ALTER TABLE sys_log ADD INDEX idx_sys_log_type_created_id (type, create_at, id), ALGORITHM=INPLACE, LOCK=NONE'
);
PREPARE log_type_index_stmt FROM @log_type_index_sql;
EXECUTE log_type_index_stmt;
DEALLOCATE PREPARE log_type_index_stmt;
