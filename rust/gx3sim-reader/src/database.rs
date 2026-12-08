//! Queries against an immutable SQLite database from a GX3 archive member.

use crate::archive::Archive;
use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::ptr::{self, NonNull};

#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    Null,
    Integer(i64),
    Real(f64),
    Text(String),
    Blob(Vec<u8>),
}

impl Value {
    pub fn integer(&self) -> Option<i64> {
        match self {
            Self::Integer(value) => Some(*value),
            _ => None,
        }
    }

    pub fn text(&self) -> Option<&str> {
        match self {
            Self::Text(value) => Some(value),
            _ => None,
        }
    }

    pub fn blob(&self) -> Option<&[u8]> {
        match self {
            Self::Blob(value) => Some(value),
            _ => None,
        }
    }
}

pub struct Database {
    connection: NonNull<Connection>,
    name: String,
    // SQLite borrows this allocation until sqlite3_close returns.
    _data: Vec<u8>,
}

type EditAuthorizer = unsafe extern "C" fn(
    *mut c_void,
    c_int,
    *const c_char,
    *const c_char,
    *const c_char,
    *const c_char,
) -> c_int;

impl Database {
    pub fn member(archive: &Archive, name: &str) -> Result<Self, String> {
        Self::open(archive.read(name)?, name)
    }

    pub fn open(data: Vec<u8>, name: &str) -> Result<Self, String> {
        Self::connect(data, name, None)
    }

    fn connect(
        mut data: Vec<u8>,
        name: &str,
        edit: Option<(usize, EditAuthorizer)>,
    ) -> Result<Self, String> {
        if data.is_empty() {
            return Err(format!("{name} は空です。"));
        }
        if !data.starts_with(b"SQLite format 3\0") {
            return Err(format!("{name} のSQLiteヘッダーを確認できません。"));
        }
        let len = i64::try_from(data.len())
            .map_err(|_| format!("{name} のSQLiteデータが大きすぎます。"))?;
        if let Some((growth, _)) = edit {
            let capacity = data
                .len()
                .checked_add(growth)
                .ok_or("SQLiteサイズの上限を超えました")?;
            data.resize(capacity, 0);
        }
        let mut raw = ptr::null_mut();
        // The result is owned even on an open failure, unless SQLite returns null.
        let result = unsafe {
            sqlite3_open_v2(
                c":memory:".as_ptr(),
                &mut raw,
                SQLITE_OPEN_READWRITE | SQLITE_OPEN_CREATE | SQLITE_OPEN_MEMORY,
                ptr::null(),
            )
        };
        let connection =
            NonNull::new(raw).ok_or_else(|| format!("{name} のSQLite接続を開けません。"))?;
        let mut db = Self {
            connection,
            name: name.into(),
            _data: data,
        };
        db.check(result)?;
        // SQLite borrows the allocation and may grow only within the reserved space.
        let result = unsafe {
            sqlite3_deserialize(
                raw,
                c"main".as_ptr(),
                db._data.as_mut_ptr(),
                len,
                db._data.len() as i64,
                if edit.is_some() {
                    0
                } else {
                    SQLITE_DESERIALIZE_READONLY
                },
            )
        };
        db.check(result)?;
        db.query("PRAGMA trusted_schema = OFF")?;
        if let Some((_, authorize)) = edit {
            db.check(unsafe { sqlite3_set_authorizer(raw, Some(authorize), ptr::null_mut()) })?;
            return Ok(db);
        }
        db.query("PRAGMA query_only = ON")?;
        // Apply the authorizer after connection initialization so that callers
        // can only read rows or inspect column definitions.
        db.check(unsafe { sqlite3_set_authorizer(raw, Some(read_only), ptr::null_mut()) })?;
        Ok(db)
    }

    pub(crate) fn update_template_st(
        data: Vec<u8>,
        member: &str,
        id: &str,
        source: &str,
    ) -> Result<Vec<u8>, String> {
        let db = Self::editable_sheet(data, member, source.len())?;
        let rows = db.query_params(
            "UPDATE StBlocks SET data=? WHERE id=? RETURNING id",
            &[Value::Text(source.into()), Value::Text(id.into())],
        )?;
        if rows.len() != 1 {
            return Err("ST本文の差し替え後に本文DBを検証できませんでした".into());
        }
        db.edited_bytes()
    }

    pub(crate) fn editable_sheet(data: Vec<u8>, name: &str, bytes: usize) -> Result<Self, String> {
        let growth = bytes
            .checked_mul(2)
            .and_then(|n| n.checked_add(65536))
            .ok_or("SQLiteサイズの上限を超えました")?;
        Self::connect(data, name, Some((growth, edit_sheet)))
    }

    pub(crate) fn editable_skeleton(
        data: Vec<u8>,
        name: &str,
        growth: usize,
    ) -> Result<Self, String> {
        Self::connect(data, name, Some((growth, edit_skeleton)))
    }

    pub(crate) fn edited_bytes(&self) -> Result<Vec<u8>, String> {
        if self.query("PRAGMA integrity_check")? != vec![vec![Value::Text("ok".into())]] {
            return Err(self.error("更新後のSQLite整合性検査に失敗しました"));
        }
        let pages = self.query("PRAGMA page_count")?[0][0]
            .integer()
            .ok_or("SQLiteのページ数が不正です")?;
        let page_size = self.query("PRAGMA page_size")?[0][0]
            .integer()
            .ok_or("SQLiteのページサイズが不正です")?;
        let size = pages
            .checked_mul(page_size)
            .and_then(|value| usize::try_from(value).ok())
            .ok_or("SQLiteのサイズが不正です")?;
        Ok(self
            ._data
            .get(..size)
            .ok_or("SQLiteのサイズが範囲外です")?
            .to_vec())
    }

    pub fn query(&self, sql: &str) -> Result<Vec<Vec<Value>>, String> {
        self.query_params(sql, &[])
    }

    pub fn query_params(&self, sql: &str, params: &[Value]) -> Result<Vec<Vec<Value>>, String> {
        let sql = CString::new(sql).map_err(|_| self.error("SQLにNUL文字が含まれています。"))?;
        let mut raw = ptr::null_mut();
        let mut tail = ptr::null();
        // The statement outlives neither the connection nor any bound value.
        self.check(unsafe {
            sqlite3_prepare_v2(
                self.connection.as_ptr(),
                sql.as_ptr(),
                -1,
                &mut raw,
                &mut tail,
            )
        })?;
        let statement =
            Statement(NonNull::new(raw).ok_or_else(|| self.error("SQLの文がありません。"))?);
        // SQLite sets the tail to the uncompiled part of the input C string.
        let tail = unsafe { CStr::from_ptr(tail) };
        if tail
            .to_bytes()
            .iter()
            .any(|byte| !byte.is_ascii_whitespace())
        {
            return Err(self.error("SQLは1文ずつ指定してください。"));
        }
        if unsafe { sqlite3_bind_parameter_count(raw) } as usize != params.len() {
            return Err(self.error("SQLのパラメータ数が一致しません。"));
        }
        for (index, value) in params.iter().enumerate() {
            statement.bind(self, index as c_int + 1, value)?;
        }
        let count = unsafe { sqlite3_column_count(raw) };
        let mut rows = Vec::new();
        loop {
            match unsafe { sqlite3_step(raw) } {
                SQLITE_ROW => {
                    let row = (0..count)
                        .map(|index| statement.value(self, index))
                        .collect::<Result<Vec<_>, _>>()?;
                    rows.push(row);
                }
                SQLITE_DONE => return Ok(rows),
                _ => return Err(self.sqlite_error()),
            }
        }
    }

    fn check(&self, result: c_int) -> Result<(), String> {
        if result == SQLITE_OK {
            Ok(())
        } else {
            Err(self.sqlite_error())
        }
    }

    fn error(&self, message: &str) -> String {
        format!("{} の読込エラー（{message}）", self.name)
    }

    fn sqlite_error(&self) -> String {
        // The SQLite connection owns the message string.
        unsafe {
            let message = CStr::from_ptr(sqlite3_errmsg(self.connection.as_ptr()));
            self.error(&message.to_string_lossy())
        }
    }
}

impl Drop for Database {
    fn drop(&mut self) {
        // All statements are private to query_params and have been finalized.
        unsafe { sqlite3_close(self.connection.as_ptr()) };
    }
}

struct Statement(NonNull<PreparedStatement>);

impl Statement {
    fn bind(&self, db: &Database, index: c_int, value: &Value) -> Result<(), String> {
        let statement = self.0.as_ptr();
        // SQLITE_STATIC (None) borrows the buffer through statement finalization.
        // query_params keeps all parameter values alive for the entire statement.
        let result = unsafe {
            match value {
                Value::Null => sqlite3_bind_null(statement, index),
                Value::Integer(value) => sqlite3_bind_int64(statement, index, *value),
                Value::Real(value) => sqlite3_bind_double(statement, index, *value),
                Value::Text(value) => sqlite3_bind_text(
                    statement,
                    index,
                    value.as_ptr().cast(),
                    parameter_len(db, value.len())?,
                    None,
                ),
                Value::Blob(value) => sqlite3_bind_blob(
                    statement,
                    index,
                    value.as_ptr().cast(),
                    parameter_len(db, value.len())?,
                    None,
                ),
            }
        };
        db.check(result)
    }

    fn value(&self, db: &Database, index: c_int) -> Result<Value, String> {
        let statement = self.0.as_ptr();
        // The column index comes from this statement's column count, and
        // text/blob data are copied before SQLite advances to the next row.
        unsafe {
            match sqlite3_column_type(statement, index) {
                SQLITE_NULL => Ok(Value::Null),
                SQLITE_INTEGER => Ok(Value::Integer(sqlite3_column_int64(statement, index))),
                SQLITE_FLOAT => Ok(Value::Real(sqlite3_column_double(statement, index))),
                SQLITE_TEXT => {
                    let ptr = sqlite3_column_text(statement, index);
                    let len = sqlite3_column_bytes(statement, index) as usize;
                    if ptr.is_null() {
                        return Err(db.sqlite_error());
                    }
                    let bytes = std::slice::from_raw_parts(ptr, len);
                    let text = std::str::from_utf8(bytes)
                        .map_err(|_| db.error("SQLiteの文字列がUTF-8ではありません。"))?;
                    Ok(Value::Text(text.to_owned()))
                }
                SQLITE_BLOB => {
                    let ptr = sqlite3_column_blob(statement, index).cast::<u8>();
                    let len = sqlite3_column_bytes(statement, index) as usize;
                    if len == 0 {
                        return Ok(Value::Blob(Vec::new()));
                    }
                    if ptr.is_null() {
                        return Err(db.sqlite_error());
                    }
                    Ok(Value::Blob(std::slice::from_raw_parts(ptr, len).to_vec()))
                }
                _ => Err(db.error("SQLiteの列型を読み取れません。")),
            }
        }
    }
}

impl Drop for Statement {
    fn drop(&mut self) {
        // Each successful prepare owns one statement to finalize.
        unsafe { sqlite3_finalize(self.0.as_ptr()) };
    }
}

fn parameter_len(db: &Database, size: usize) -> Result<c_int, String> {
    c_int::try_from(size).map_err(|_| db.error("SQLのパラメータが大きすぎます。"))
}

unsafe extern "C" fn read_only(
    _context: *mut c_void,
    action: c_int,
    first: *const c_char,
    second: *const c_char,
    _database: *const c_char,
    _trigger: *const c_char,
) -> c_int {
    match action {
        SQLITE_SELECT | SQLITE_READ | SQLITE_FUNCTION | SQLITE_RECURSIVE => SQLITE_OK,
        SQLITE_PRAGMA if !first.is_null() && !second.is_null() => {
            // Parameters are SQLite-owned, NUL-terminated strings for this call.
            let pragma = unsafe { CStr::from_ptr(first) };
            if pragma.to_bytes().eq_ignore_ascii_case(b"table_info")
                || pragma.to_bytes().eq_ignore_ascii_case(b"table_xinfo")
            {
                return SQLITE_OK;
            }
            SQLITE_DENY
        }
        _ => SQLITE_DENY,
    }
}

unsafe extern "C" fn edit_sheet(
    context: *mut c_void,
    action: c_int,
    first: *const c_char,
    second: *const c_char,
    database: *const c_char,
    trigger: *const c_char,
) -> c_int {
    if !first.is_null() {
        let name = unsafe { CStr::from_ptr(first) }.to_bytes();
        if !trigger.is_null() {
            let own_trigger = unsafe { CStr::from_ptr(trigger) } == c"LadderBlockDeleteTrigger";
            let old_column = !second.is_null()
                && matches!(
                    unsafe { CStr::from_ptr(second) }.to_bytes(),
                    b"id" | b"blocktype"
                );
            return if own_trigger
                && ((action == SQLITE_READ && name == b"LadderBlocks" && old_column)
                    || (action == SQLITE_INSERT && name == b"DeletedBlockTable"))
            {
                SQLITE_OK
            } else {
                SQLITE_DENY
            };
        }
        if action == SQLITE_PRAGMA
            && matches!(name, b"integrity_check" | b"page_count" | b"page_size")
            && second.is_null()
        {
            return SQLITE_OK;
        }
        if !database.is_null() && unsafe { CStr::from_ptr(database) } == c"main" {
            let column_is_data = !second.is_null() && unsafe { CStr::from_ptr(second) } == c"data";
            if (action == SQLITE_UPDATE
                && matches!(name, b"StBlocks" | b"worksheet")
                && column_is_data)
                || (matches!(action, SQLITE_DELETE | SQLITE_INSERT) && name == b"LadderBlocks")
            {
                return SQLITE_OK;
            }
        }
    }
    if !trigger.is_null() {
        return SQLITE_DENY;
    }
    unsafe { read_only(context, action, first, second, database, trigger) }
}

unsafe extern "C" fn edit_skeleton(
    context: *mut c_void,
    action: c_int,
    first: *const c_char,
    second: *const c_char,
    database: *const c_char,
    trigger: *const c_char,
) -> c_int {
    if !first.is_null()
        && !database.is_null()
        && trigger.is_null()
        && unsafe { CStr::from_ptr(database) } == c"main"
    {
        let name = unsafe { CStr::from_ptr(first) }.to_bytes();
        let column = if second.is_null() {
            &[][..]
        } else {
            unsafe { CStr::from_ptr(second) }.to_bytes()
        };
        let allowed = match action {
            SQLITE_INSERT => matches!(
                name,
                b"LabelTbl"
                    | b"RowTbl"
                    | b"ColumnDataTbl"
                    | b"ColumnPropertyTbl"
                    | b"RowRelationTbl"
                    | b"InstanceLayerTbl"
                    | b"ArrayInfoTbl"
            ),
            SQLITE_UPDATE => match name {
                b"StBlocks" => matches!(column, b"id" | b"data"),
                b"LadderBlocks" | b"worksheet" => column == b"id",
                b"ColumnDataTbl" => matches!(column, b"ColumnStrValue" | b"ColumnIntValue"),
                _ => false,
            },
            SQLITE_DELETE => matches!(name, b"T_Block" | b"T_Step" | b"T_SourcePos"),
            _ => false,
        };
        if allowed {
            return SQLITE_OK;
        }
    }
    if matches!(action, SQLITE_INSERT | SQLITE_UPDATE | SQLITE_DELETE) {
        return SQLITE_DENY;
    }
    unsafe { edit_sheet(context, action, first, second, database, trigger) }
}

const SQLITE_OK: c_int = 0;
const SQLITE_DENY: c_int = 1;
const SQLITE_ROW: c_int = 100;
const SQLITE_DONE: c_int = 101;
const SQLITE_INTEGER: c_int = 1;
const SQLITE_FLOAT: c_int = 2;
const SQLITE_TEXT: c_int = 3;
const SQLITE_BLOB: c_int = 4;
const SQLITE_NULL: c_int = 5;
const SQLITE_DELETE: c_int = 9;
const SQLITE_INSERT: c_int = 18;
const SQLITE_PRAGMA: c_int = 19;
const SQLITE_READ: c_int = 20;
const SQLITE_SELECT: c_int = 21;
const SQLITE_UPDATE: c_int = 23;
const SQLITE_FUNCTION: c_int = 31;
const SQLITE_RECURSIVE: c_int = 33;
const SQLITE_OPEN_READWRITE: c_int = 0x0000_0002;
const SQLITE_OPEN_CREATE: c_int = 0x0000_0004;
const SQLITE_OPEN_MEMORY: c_int = 0x0000_0080;
const SQLITE_DESERIALIZE_READONLY: u32 = 4;

#[repr(C)]
struct Connection {
    _private: [u8; 0],
}

#[repr(C)]
struct PreparedStatement {
    _private: [u8; 0],
}

type Destructor = Option<unsafe extern "C" fn(*mut c_void)>;
type Authorizer = Option<
    unsafe extern "C" fn(
        *mut c_void,
        c_int,
        *const c_char,
        *const c_char,
        *const c_char,
        *const c_char,
    ) -> c_int,
>;

#[link(name = "sqlite3")]
extern "C" {
    fn sqlite3_open_v2(
        filename: *const c_char,
        db: *mut *mut Connection,
        flags: c_int,
        vfs: *const c_char,
    ) -> c_int;
    fn sqlite3_deserialize(
        db: *mut Connection,
        schema: *const c_char,
        data: *mut u8,
        content_size: i64,
        buffer_size: i64,
        flags: u32,
    ) -> c_int;
    fn sqlite3_set_authorizer(
        db: *mut Connection,
        callback: Authorizer,
        context: *mut c_void,
    ) -> c_int;
    fn sqlite3_errmsg(db: *mut Connection) -> *const c_char;
    fn sqlite3_close(db: *mut Connection) -> c_int;
    fn sqlite3_prepare_v2(
        db: *mut Connection,
        sql: *const c_char,
        len: c_int,
        statement: *mut *mut PreparedStatement,
        tail: *mut *const c_char,
    ) -> c_int;
    fn sqlite3_step(statement: *mut PreparedStatement) -> c_int;
    fn sqlite3_finalize(statement: *mut PreparedStatement) -> c_int;
    fn sqlite3_bind_parameter_count(statement: *mut PreparedStatement) -> c_int;
    fn sqlite3_bind_null(statement: *mut PreparedStatement, index: c_int) -> c_int;
    fn sqlite3_bind_int64(statement: *mut PreparedStatement, index: c_int, value: i64) -> c_int;
    fn sqlite3_bind_double(statement: *mut PreparedStatement, index: c_int, value: f64) -> c_int;
    fn sqlite3_bind_text(
        statement: *mut PreparedStatement,
        index: c_int,
        value: *const c_char,
        len: c_int,
        destructor: Destructor,
    ) -> c_int;
    fn sqlite3_bind_blob(
        statement: *mut PreparedStatement,
        index: c_int,
        value: *const c_void,
        len: c_int,
        destructor: Destructor,
    ) -> c_int;
    fn sqlite3_column_count(statement: *mut PreparedStatement) -> c_int;
    fn sqlite3_column_type(statement: *mut PreparedStatement, index: c_int) -> c_int;
    fn sqlite3_column_int64(statement: *mut PreparedStatement, index: c_int) -> i64;
    fn sqlite3_column_double(statement: *mut PreparedStatement, index: c_int) -> f64;
    fn sqlite3_column_text(statement: *mut PreparedStatement, index: c_int) -> *const u8;
    fn sqlite3_column_blob(statement: *mut PreparedStatement, index: c_int) -> *const c_void;
    fn sqlite3_column_bytes(statement: *mut PreparedStatement, index: c_int) -> c_int;
}
