import { parseSqlQueryResult } from './tool-parsing.ts';

interface Call { tool: string; isError: boolean; result: string }

// Compare only unambiguous scalar results. A missing match is a reason to inspect the
// original, not proof that a rounded, converted or computed answer is wrong.
export function scalarDiscrepancy(calls: Call[], answer: string): string | undefined {
    if (calls.length !== 1 || calls[0].isError || calls[0].tool !== 'sql_select') return;
    const sql = parseSqlQueryResult(calls[0].result);
    if (!sql?.success || sql.columns.length !== 1 || sql.rows.length !== 1 ||
        !Array.isArray(sql.rows[0]) || sql.rows[0].length !== 1) return;
    const value = sql.rows[0][0];
    if (typeof value !== 'number' || !Number.isFinite(value) ||
        (Number.isInteger(value) && !Number.isSafeInteger(value))) return;
    const values = answer.replace(/(\d),(?=\d{3}\b)/g, '$1')
        .match(/[-+−]?\d+(?:\.\d+)?(?:[eE][+-]?\d+)?%?/g);
    if (!values?.length || values.some(n => Number(n.replace('−','-')) === value)) return;
    return String(value);
}
