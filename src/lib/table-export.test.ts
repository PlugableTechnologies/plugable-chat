import { test } from 'node:test';
import assert from 'node:assert/strict';
import { csv, orderRows } from './table-export.ts';

test('CSV preserves real numbers and quotes, neutralizes formulas and handles multiline results', () => {
    assert.equal(csv([['a"b', 'x,y', 'x\ny', null, -4, ' =SUM(A1)']]),
        '"a""b","x,y","x\ny","","-4","\' =SUM(A1)"\r\n');
});
test('sorting leaves source rows intact and nulls last', () => {
    const rows = [[null],[10],[2]];
    assert.deepEqual(orderRows(rows, 0, 1), [[2],[10],[null]]);
    assert.deepEqual(orderRows(rows, 0, -1), [[10],[2],[null]]);
    assert.deepEqual(rows, [[null],[10],[2]]);
});
