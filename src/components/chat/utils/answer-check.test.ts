import test from 'node:test';
import assert from 'node:assert/strict';
import { scalarDiscrepancy } from './answer-check.ts';

const call = (rows: number[][]) => ({
    tool:'sql_select', isError:false, result:JSON.stringify({ success:true, columns:['total'], rows })
});

test('single numeric result uses exact values and accounts for grouping and sign', () => {
    assert.equal(scalarDiscrepancy([call([[227299]])], 'There were 227,299.'), undefined);
    assert.equal(scalarDiscrepancy([call([[17]])], 'There were 117.'), '17');
    assert.equal(scalarDiscrepancy([call([[-17]])], 'There were 17.'), '-17');
    assert.equal(scalarDiscrepancy([call([[17]])], '17%'), '17');
});

test('avoid scalar claims about multi-row, failed, missing or mixed results', () => {
    const one = call([[17]]);
    for (const calls of [[call([[12],[5]])], [one,one], [{...one,isError:true}], [{...one,result:'broken'}], []])
        assert.equal(scalarDiscrepancy(calls,'99'),undefined);
});
