//! 笔记库结构版本与迁移：表/列/索引/FTS trigger 的创建与升级，零 gpui 依赖。
//!
//! 唯一版本口径见 [`SCHEMA_VERSION`]；改动 `notes` / `notes_fts` / FTS trigger
//! 定义就 +1。调用方（[`crate::NoteStore::open`]）只调 [`ensure_schema`]。

use rusqlite::{Connection, params};

/// 高频查询索引：`list` / `search_fts` / `search_like` 三处共用，快路径与慢迁移同一定义。
pub(crate) const IDX_DDL: &str = "CREATE INDEX IF NOT EXISTS idx_notes_list ON notes(deleted_at, pinned DESC, updated_at DESC, id DESC);";

/// 结构版本。改动 `notes` / `notes_fts` / FTS trigger 定义就 +1：
/// 只有版本落后时才会重建 FTS 索引并回填、重跑 trigger，避免每次启动都把整库重写一遍。
/// trigger 的存在性只按**名字**判断（见 [`schema_is_current`]），所以改 trigger 定义
/// 必须靠版本号推进才会落到老库上，否则 `user_version` 已相等的库永远留着旧定义。
pub(crate) const SCHEMA_VERSION: i64 = 3;

pub(crate) const FTS_TRIGGERS: [&str; 3] = ["notes_ai", "notes_ad", "notes_au"];

/// FTS 的三个同步 trigger。
/// `notes_au` 只跟随 `content`：软删 / 恢复 / 置顶都不改正文，不带 `OF content`
/// 时每次置顶都要把单条最多 1 MiB 的正文重新 untokenize + tokenize 一遍。
pub(crate) const CREATE_FTS_TRIGGERS: &str = r#"
DROP TRIGGER IF EXISTS notes_ai;
DROP TRIGGER IF EXISTS notes_ad;
DROP TRIGGER IF EXISTS notes_au;
CREATE TRIGGER notes_ai AFTER INSERT ON notes BEGIN
    INSERT INTO notes_fts(rowid, content) VALUES (new.id, new.content);
END;
CREATE TRIGGER notes_ad AFTER DELETE ON notes BEGIN
    INSERT INTO notes_fts(notes_fts, rowid, content) VALUES ('delete', old.id, old.content);
END;
CREATE TRIGGER notes_au AFTER UPDATE OF content ON notes BEGIN
    INSERT INTO notes_fts(notes_fts, rowid, content) VALUES ('delete', old.id, old.content);
    INSERT INTO notes_fts(rowid, content) VALUES (new.id, new.content);
END;
"#;

/// 探测 `notes` 的列。读 PRAGMA 失败必须上抛：吞成“空列集合”会让调用方去补一个
/// 本来就存在的列，拿到 `duplicate column name`，再被误判成库损坏。
fn note_columns(conn: &Connection) -> Result<Vec<String>, String> {
    let mut stmt = conn
        .prepare("SELECT name FROM pragma_table_info('notes')")
        .map_err(|e| e.to_string())?;
    let iter = stmt
        .query_map([], |row| row.get::<_, String>(0))
        .map_err(|e| e.to_string())?;
    let mut out = Vec::new();
    for c in iter {
        out.push(c.map_err(|e| e.to_string())?);
    }
    Ok(out)
}

/// SQLite 列名不区分大小写：库里若是 `Pinned`，用 `==` 会判成缺列，接着
/// `ALTER TABLE ... ADD COLUMN pinned` 撞 `duplicate column name`（补列是硬错），整库打不开。
fn has_column(cols: &[String], name: &str) -> bool {
    cols.iter().any(|c| c.eq_ignore_ascii_case(name))
}

/// 库对象是否存在。trigger 与 FTS 的存在性判断都走 `sqlite_master`，风格统一。
fn object_exists(conn: &Connection, kind: &str, name: &str) -> Result<bool, String> {
    conn.query_row(
        "SELECT count(*) FROM sqlite_master WHERE type=?1 AND name=?2",
        params![kind, name],
        |row| row.get::<_, i64>(0),
    )
    .map(|n| n > 0)
    .map_err(|e| e.to_string())
}

/// 结构是否已经是当前版本：`notes` 新列齐全、FTS 表在、三个 trigger 在。
/// 只有全中才允许走零 DDL 的打开路径。
///
/// 故意**容忍**残留的 `tags` 列：`ALTER TABLE ... DROP COLUMN tags` 失败只 warn
/// （让一个 drop 不掉的库永远打不开，比多留个不参与任何读写的列严重得多），
/// 而版本号照写。若这里仍把 tags 判为 not current，这类库每次启动都会
/// `DROP TRIGGER` + `CREATE TRIGGER` + 写 `user_version`，正是多窗口抢写锁的来源。
fn schema_is_current(conn: &Connection) -> Result<bool, String> {
    let cols = note_columns(conn)?;
    if !has_column(&cols, "pinned") || !has_column(&cols, "deleted_at") {
        return Ok(false);
    }
    for trigger in FTS_TRIGGERS {
        if !object_exists(conn, "trigger", trigger)? {
            return Ok(false);
        }
    }
    object_exists(conn, "table", "notes_fts")
}

/// 建表 / 迁移列 / 建索引。收 `&Connection` 纯函数式：重试与备份在
/// [`crate::NoteStore::open`] 里做，不再把 `MutexGuard` 穿进内层。
pub(crate) fn ensure_schema(conn: &Connection) -> Result<(), String> {
    let version: i64 = conn
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .map_err(|e| e.to_string())?;
    // 比程序新的库：连 journal_mode 都不写，直接上抛。
    // 重建条件用的是 `version < SCHEMA_VERSION`，但末尾无条件写版本号，
    // 不挡住更高版本就会把未知的新库静默降级标成旧版（元数据改坏、结构却没降），
    // 之后新旧程序会各自在一份混合状态的库上再迁移一遍。
    if version > SCHEMA_VERSION {
        return Err(format!(
            "note.db schema version {} is newer than this app supports ({})",
            version, SCHEMA_VERSION
        ));
    }
    // journal_mode 落在库头、foreign_keys 是连接级，这两个每次打开都要设。
    conn.execute_batch("PRAGMA journal_mode=WAL; PRAGMA foreign_keys=ON;")
        .map_err(|e| e.to_string())?;

    // 快路径：结构已是最新就一条 DDL 都不发。DROP + CREATE trigger 是写事务，
    // 多窗口同时启动时会互相抢写锁，是 `database is locked` 的主要来源。
    if version == SCHEMA_VERSION && schema_is_current(conn)? {
        // 高频查询索引：list / search_fts / search_like 三处都是
        // WHERE deleted_at IS NULL ORDER BY pinned DESC, updated_at DESC, id DESC，
        // 无索引时 notes>10k 即全表扫 + 排序。IF NOT EXISTS 原地补建，老库不升版也能用上。
        // 注意 LIKE '%term%' 前缀通配无法用索引，中文检索仍走 FTS 主路径 + 子串并集，这里只加速过滤与排序。
        conn.execute_batch(IDX_DDL).map_err(|e| e.to_string())?;
        return Ok(());
    }

    conn.execute_batch(
        r#"
        CREATE TABLE IF NOT EXISTS notes (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            content TEXT NOT NULL,
            pinned INTEGER NOT NULL DEFAULT 0,
            created_at INTEGER NOT NULL,
            updated_at INTEGER NOT NULL,
            deleted_at INTEGER
        );
        "#,
    )
    .map_err(|e| e.to_string())?;

    let cols = note_columns(conn)?;
    // 老库去 tags 列：无历史包袱，直接删列，不留双写。
    // 必须先删 trigger：它们引用了 new.tags / old.tags，DROP COLUMN 会因此失败。
    if has_column(&cols, "tags") {
        conn.execute_batch(
            "DROP TRIGGER IF EXISTS notes_ai; DROP TRIGGER IF EXISTS notes_ad; DROP TRIGGER IF EXISTS notes_au;",
        )
        .map_err(|e| e.to_string())?;
        // 删列失败不致命：tags 不参与任何读写，留着也不影响数据（不吞掉日志即可）。
        // 让 drop 失败变成硬错就等于“一个 drop 不掉的库永远打不开”，比多留一列严重得多。
        // 配套：[`schema_is_current`] 容忍残留 tags，这类库不会因此每次启动都重跑 DDL。
        //
        // 前提写全：所有写路径都按列名列举 insert/update，残留 tags 必须有**默认值**
        // 才不会挡住写入。本程序历史版本建的 tags 均为 `NOT NULL DEFAULT ''`，所以
        // warn 放行是安全的。若碰上 `NOT NULL` 且无默认值的外来库，这个 warn 会变成“库能开、
        // 每次 create/update 都 `NOT NULL constraint failed`”，而版本号已写 3、drop 永不再重试。
        if let Err(e) = conn.execute("ALTER TABLE notes DROP COLUMN tags", []) {
            log::warn!("remove tags column failed: {}", e);
        }
    }
    // 补列必须硬错：先前用 warn 放过后照样写版本号，此后 `list` / `get` / `search_like`
    // 每条查询都是 `no such column`，而且版本已是新版永远不再重试——库就此报废。
    if !has_column(&cols, "pinned") {
        conn.execute(
            "ALTER TABLE notes ADD COLUMN pinned INTEGER NOT NULL DEFAULT 0",
            [],
        )
        .map_err(|e| format!("migrate pinned column failed: {}", e))?;
    }
    // 软删列：NULL = 未删除，所以补列后既有行天然全部“未删”。
    if !has_column(&cols, "deleted_at") {
        conn.execute("ALTER TABLE notes ADD COLUMN deleted_at INTEGER", [])
            .map_err(|e| format!("migrate deleted_at column failed: {}", e))?;
    }

    // FTS 只在版本落后或表缺失时重建（DROP + 全量回填会重写整个索引，不该每次启动都做）
    let fts_exists = object_exists(conn, "table", "notes_fts")?;
    if version < SCHEMA_VERSION || !fts_exists {
        conn.execute_batch(
            r#"
            DROP TABLE IF EXISTS notes_fts;
            CREATE VIRTUAL TABLE notes_fts USING fts5(content, content='notes', content_rowid='id', tokenize='unicode61');
            INSERT INTO notes_fts(rowid, content) SELECT id, content FROM notes;
            "#,
        )
        .map_err(|e| e.to_string())?;
    }

    // trigger 定义随时可重建（DDL 不涉数据），且必须与当前 FTS 列一致。
    // 注意得在建好 notes_fts 之后：SQLite 建 trigger 时会校验引用对象存在。
    conn.execute_batch(CREATE_FTS_TRIGGERS)
        .map_err(|e| e.to_string())?;

    // 高频查询索引：与快路径同一定義，老库走慢迁移时在此补齐；新库建表后在此落地。
    // LIKE '%term%' 无法用索引，保持 FTS 主路径不变。
    conn.execute_batch(IDX_DDL).map_err(|e| e.to_string())?;

    // 版本号最后写，写之前复核列：任何一步静默失败都不许把库标成新版，
    // 否则后续查询撞 `no such column`，且版本已满、永远不再重试。
    let cols = note_columns(conn)?;
    if !has_column(&cols, "pinned") || !has_column(&cols, "deleted_at") {
        return Err("notes table still misses pinned/deleted_at after migration".to_string());
    }
    conn.execute_batch(&format!("PRAGMA user_version={};", SCHEMA_VERSION))
        .map_err(|e| e.to_string())?;
    Ok(())
}
