type Cell = string | number | boolean | null;
export function csv(rows: Cell[][]) {
    function field(value: Cell) {
        let text = String(value ?? '');
        // Prevent spreadsheet applications from interpreting imported text as a formula.
        if (typeof value === 'string' && /^(?:\s*[=+@-]|[\t\r\n])/.test(text)) text = "'" + text;
        return '"' + text.replace(/"/g, '""') + '"';
    }
    return rows.map(row => row.map(field).join(',')).join('\r\n') + '\r\n';
}

export function orderRows(rows: Cell[][], index: number, direction: number) {
    return [...rows].sort((a, b) => {
        const x = a[index], y = b[index];
        if (x === null || y === null) return Number(x === null) - Number(y === null);
        if (typeof x === 'number' && typeof y === 'number') return direction * (x - y);
        return direction * String(x).localeCompare(String(y), undefined, { numeric: true });
    });
}
