import { invoke } from "@tauri-apps/api/core";
import type { Locale } from "../lib/i18n";

/** 寫入管控等級，由嚴到寬。與 Rust `DbGuardLevel` 相同。 */
export type DbGuardLevel = "read_only" | "confirm_writes" | "graded" | "unrestricted";
export const DB_GUARD_LEVELS: DbGuardLevel[] = ["read_only", "confirm_writes", "graded", "unrestricted"];

export type DbType = "postgresql" | "mysql" | "sqlite" | "mssql" | "db2";

export interface DbConnectionInfo {
  id: string;
  name: string;
  db_type: DbType;
  host: string;
  port: number;
  database: string;
  username: string;
  default_schema?: string | null;
  write_guard?: DbGuardLevel;
  is_connected: boolean;
}

export interface DbConnectionInput {
  id?: string;
  name: string;
  db_type: DbType;
  host: string;
  port: number;
  database: string;
  username: string;
  password: string;
  default_schema?: string | null;
  write_guard?: DbGuardLevel;
}

export interface TableInfo {
  name: string;
  table_type: "table" | "view";
}

export interface ColumnInfo {
  name: string;
  data_type: string;
  nullable: boolean;
  default: string | null;
}

export interface QueryResult {
  columns: string[];
  rows: (string | number | boolean | null)[][];
  affected_rows: number | null;
  execution_time_ms: number;
  error: string | null;
}

export const DB_TYPE_LABELS: Record<DbType, string> = {
  postgresql: "PostgreSQL",
  mysql: "MySQL",
  sqlite: "SQLite",
  mssql: "MSSQL",
  db2: "DB2",
};

export const DB_DEFAULT_PORTS: Record<DbType, number> = {
  postgresql: 5432,
  mysql: 3306,
  sqlite: 0,
  mssql: 1433,
  db2: 50000,
};

export function dbListConnections(): Promise<DbConnectionInfo[]> {
  return invoke("db_list_connections");
}

export function dbAddConnection(input: DbConnectionInput): Promise<string> {
  return invoke("db_add_connection", { input });
}

export function dbUpdateConnection(input: DbConnectionInput): Promise<void> {
  return invoke("db_update_connection", { input });
}

export function dbRemoveConnection(id: string): Promise<void> {
  return invoke("db_remove_connection", { id });
}

export function dbTestConnection(input: DbConnectionInput): Promise<void> {
  return invoke("db_test_connection", { input });
}

export function dbConnect(id: string): Promise<void> {
  return invoke("db_connect", { id });
}

export function dbDisconnect(id: string): Promise<void> {
  return invoke("db_disconnect", { id });
}

export function dbListSchemas(connectionId: string): Promise<string[]> {
  return invoke("db_list_schemas", { connectionId });
}

export function dbListTables(connectionId: string, schema: string): Promise<TableInfo[]> {
  return invoke("db_list_tables", { connectionId, schema });
}

export function dbGetTableSchema(connectionId: string, schema: string, table: string): Promise<ColumnInfo[]> {
  return invoke("db_get_table_schema", { connectionId, schema, table });
}

/**
 * `source`：AI 對話產生的 SQL 要用 "ai"（預設，走寫入管控）；使用者在 SQL 編輯器自己下的用 "manual"。
 * `locale` 決定授權框與拒絕原因的語言。
 */
export function dbExecuteQuery(
  connectionId: string,
  sql: string,
  schema?: string,
  opts?: { source?: "ai" | "manual"; locale?: Locale },
): Promise<QueryResult> {
  return invoke("db_execute_query", { connectionId, sql, schema, source: opts?.source, locale: opts?.locale });
}

export function dbPreviewTable(connectionId: string, schema: string, table: string, page: number, pageSize: number): Promise<QueryResult> {
  return invoke("db_preview_table", { connectionId, schema, table, page, pageSize });
}

export type ConflictKind = "new" | "overwrite" | "duplicate";

/** 匯入預覽的單筆。後端刻意不送密碼過來。 */
export interface ImportPreviewItem {
  id: string;
  name: string;
  db_type: DbType;
  host: string;
  port: number;
  database: string;
  username: string;
  conflict: ConflictKind;
  existing_name?: string | null;
}

export interface ImportFailure {
  name: string;
  reason: string;
}

export interface ImportResult {
  added: number;
  overwritten: number;
  failures: ImportFailure[];
}

/** 只檢查明文 header，回傳檔案的格式版本。不需要 passphrase。 */
export function dbCheckImportFile(path: string): Promise<number> {
  return invoke("db_check_import_file", { path });
}

/** 回傳實際匯出的筆數。 */
export function dbExportConnections(path: string, ids: string[], passphrase: string): Promise<number> {
  return invoke("db_export_connections", { path, ids, passphrase });
}

export function dbPreviewImport(path: string, passphrase: string): Promise<ImportPreviewItem[]> {
  return invoke("db_preview_import", { path, passphrase });
}

export function dbImportConnections(path: string, passphrase: string, ids: string[]): Promise<ImportResult> {
  return invoke("db_import_connections", { path, passphrase, ids });
}
