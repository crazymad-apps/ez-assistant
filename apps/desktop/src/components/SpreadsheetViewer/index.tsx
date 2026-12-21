import { useMemo, useState } from "react";
import styles from "./index.module.scss";

function parseDelimited(text: string, delimiter: "," | "\t"): string[][] {
  const rows: string[][] = [];
  let row: string[] = [];
  let cell = "";
  let in_quotes = false;
  for (let i = 0; i < text.length; i += 1) {
    const ch = text[i]!;
    const next = text[i + 1];
    if (in_quotes) {
      if (ch === '"' && next === '"') {
        cell += '"';
        i += 1;
      } else if (ch === '"') {
        in_quotes = false;
      } else {
        cell += ch;
      }
      continue;
    }
    if (ch === '"') {
      in_quotes = true;
    } else if (ch === delimiter) {
      row.push(cell);
      cell = "";
    } else if (ch === "\r" && next === "\n") {
      row.push(cell);
      rows.push(row);
      row = [];
      cell = "";
      i += 1;
    } else if (ch === "\n" || ch === "\r") {
      row.push(cell);
      rows.push(row);
      row = [];
      cell = "";
    } else {
      cell += ch;
    }
  }
  if (cell.length > 0 || row.length > 0) {
    row.push(cell);
    rows.push(row);
  }
  return rows.filter((r) => r.some((c) => c.trim().length > 0));
}

export function SpreadsheetViewer(props: Readonly<{
  text: string;
  filename: string;
}>) {
  const [query, setQuery] = useState("");
  const delimiter: "," | "\t" = /\.tsv$/i.test(props.filename) ? "\t" : ",";

  const { headers, body_rows } = useMemo(() => {
    const all = parseDelimited(props.text, delimiter);
    if (all.length === 0) return { headers: [] as string[], body_rows: [] as string[][] };
    const [head, ...rest] = all;
    return { headers: head ?? [], body_rows: rest };
  }, [props.text, delimiter]);

  const filtered = useMemo(() => {
    const kw = query.trim().toLowerCase();
    if (!kw) return body_rows;
    return body_rows.filter((row) => row.some((cell) => cell.toLowerCase().includes(kw)));
  }, [body_rows, query]);

  const visible = filtered.slice(0, 1000);

  return (
    <div className={styles.root}>
      <div className={styles.bar}>
        <input
          aria-label="筛选表格内容"
          className={styles.search}
          onChange={(event) => setQuery(event.target.value)}
          placeholder="筛选行内容…"
          type="search"
          value={query}
        />
        <span className={styles.meta}>
          共 {filtered.length} 行 × {headers.length} 列
          {filtered.length > 1000 ? "（仅展示前 1000 行）" : ""}
        </span>
      </div>
      <div className={styles.table_wrap}>
        {headers.length === 0 ? (
          <p className={styles.empty}>表格为空。</p>
        ) : (
          <table className={styles.table}>
            <thead>
              <tr>
                <th className={styles.row_num}>#</th>
                {headers.map((head, index) => (
                  <th key={`${index}:${head}`}>{head || `列 ${index + 1}`}</th>
                ))}
              </tr>
            </thead>
            <tbody>
              {visible.map((row, row_index) => (
                <tr key={row_index}>
                  <td className={styles.row_num}>{row_index + 1}</td>
                  {headers.map((_, col_index) => (
                    <td key={col_index}>{row[col_index] ?? ""}</td>
                  ))}
                </tr>
              ))}
            </tbody>
          </table>
        )}
      </div>
    </div>
  );
}
