import { invoke } from '../../../lib/api';
import { csv, orderRows } from '../../../lib/table-export';
import { useMemo, useState } from 'react';
import { type SqlResult, isSqlColumnNumeric, formatSqlCellValue } from '../utils';

interface SqlResultTableProps {
    sqlResult: SqlResult;
}

/**
 * SQL Result Table component - renders tabular data from sql_select results
 * Note: SQL executed details are shown in the tool call accordion, not duplicated here
 */
export const SqlResultTable = ({ sqlResult }: SqlResultTableProps) => {
    const { columns, rows, row_count } = sqlResult;

    // Pre-compute which columns are numeric for alignment
    const numericColumns = useMemo(() => {
        return columns.map((_, idx) => isSqlColumnNumeric(rows, idx));
    }, [columns, rows]);

    const [sort, changeSort] = useState({ index: -1, direction: 1 });
    const [chart, toggle] = useState(false);
    const [status, report] = useState('');
    const sorted = useMemo(() => sort.index < 0 ? rows : orderRows(rows, sort.index, sort.direction), [rows, sort]);
    const metric = numericColumns.findIndex((numeric, idx) => numeric && idx > 0);
    const bars = sorted.slice(0, 12);
    const canChart = metric > 0 && bars.length > 0 && bars.every(row => typeof row[metric] === 'number' && Number(row[metric]) >= 0);
    const maximum = Math.max(...bars.map(row => Number(row[metric]))) || 1;
    const exportRows = async () => {
        try {
            const saved = await invoke<boolean>('export_chat_content', { format: 'csv', content: csv([columns, ...sorted]) });
            report(saved ? 'Saved' : '');
        } catch (e) { report(String(e)); }
    };
    return (
        <div className="sql-result-table mt-2">
            <div className="flex gap-3 py-2 text-xs">
                <button onClick={exportRows}>Export CSV</button>
                {canChart && <button aria-pressed={chart} onClick={() => toggle(!chart)}>{chart ? 'Hide chart' : 'Show chart'}</button>}
                <span role="status">{status}</span>
            </div>
            {chart && canChart && <figure className="text-sm space-y-1 py-2">
                <figcaption>{columns[metric]} by {columns[0]} · first {bars.length} rows</figcaption>
                {bars.map((row, index) => <div key={index} className="grid grid-cols-3 gap-3 items-center">
                    <span className="break-words">{formatSqlCellValue(row[0])}</span>
                    <div className="h-3 rounded bg-blue-500" style={{width: String(100 * Number(row[metric]) / maximum) + '%'}} />
                    <span>{formatSqlCellValue(row[metric])}</span>
                </div>)}
            </figure>}
            <div className="overflow-x-auto rounded-lg border border-gray-200">
                <table className="min-w-full text-xs">
                    <thead>
                        <tr className="bg-gray-50 border-b border-gray-200">
                            {columns.map((col, idx) => (
                                <th
                                    key={idx}
                                    className={`px-3 py-2 font-semibold text-gray-700 ${numericColumns[idx] ? 'text-right' : 'text-left'
                                        }`}
                                >
                                    <button onClick={() => changeSort({ index: idx, direction: sort.index === idx ? -sort.direction : 1 })}>
                                        {col} {sort.index === idx ? sort.direction === 1 ? '↑' : '↓' : '↕'}
                                    </button>
                                </th>
                            ))}
                        </tr>
                    </thead>
                    <tbody>
                        {sorted.map((row, rowIdx) => (
                            <tr
                                key={rowIdx}
                                className={`border-b border-gray-100 ${rowIdx % 2 === 0 ? 'bg-white' : 'bg-gray-50/50'
                                    } hover:bg-blue-50/50 transition-colors`}
                            >
                                {row.map((cell, cellIdx) => (
                                    <td
                                        key={cellIdx}
                                        className={`px-3 py-2 ${numericColumns[cellIdx] ? 'text-right font-mono' : 'text-left'
                                            } ${cell === null ? 'text-gray-400 italic' : 'text-gray-800'}`}
                                    >
                                        {formatSqlCellValue(cell)}
                                    </td>
                                ))}
                            </tr>
                        ))}
                    </tbody>
                </table>
            </div>

            {/* Footer with row count */}
            <div className="mt-1 text-xs text-gray-500">
                {row_count === 1 ? '1 row' : `${row_count.toLocaleString()} rows`} returned
            </div>
        </div>
    );
};
