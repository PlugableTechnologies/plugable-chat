// Drive the packaged app through its own turn recorder, using a separate chat store for every run.
import { spawnSync } from 'node:child_process';
import { mkdtempSync, writeFileSync, readFileSync, existsSync } from 'node:fs';
import { tmpdir, platform, arch, release } from 'node:os';
import { join, resolve } from 'node:path';
import { pathToFileURL } from 'node:url';
import { createHash } from 'node:crypto';
import { createReadStream } from 'node:fs';

const continuity = [
    ['Remember that my project is called Juniper. Reply with the name only.', 'Juniper'],
    ['What is the project called? Give just the name.', 'Juniper'],
    ['The project has 12 books. Reply with just the number of books.', '12'],
    ['We add 5 books. How many books are there now? Give just a number.', '17'],
    ['Which project owns these books? Give its name only.', 'Juniper'],
    ['We donate 3 books. How many are left? Just a number.', '14'],
    ['The project moves to Denver. Which city is it in now? Give just the city.', 'Denver'],
    ['What is the project called? Just the name.', 'Juniper'],
    ['How many books remain? Just the number.', '14'],
    ['Where is this project located? Just the city.', 'Denver'],
];

export const journeys = {
    smoke: [['What is 17 plus 6? Reply with only the number.', '23']],
    continuity,
    quality: [
        ['Only return the larger number, 72 or 91.', '91'],
        ['Return the opposite of cold. One word.', 'hot'],
        ['Which is earlier, March or June? Only the month.', 'March'],
        ['Give only the day after Thursday.', 'Friday'],
        ['Which planet is called the red planet? One word.', 'Mars'],
        ['Return the capital of Japan. Only the city.', 'Tokyo'],
        ['Only give the chemical symbol for oxygen.', 'O'],
        ['What is the plural of child? One word.', 'children'],
        ['What color is a ripe yellow banana? One word.', 'yellow'],
        ['Give the last word of: send the parcel. Word only.', 'parcel'],
        ['Sort 9,2,5 ascending. Reply with comma separated numbers only, no spaces.', '2,5,9'],
        ['Which of cherry and apple comes first alphabetically? Word only.', 'apple'],
        ['Which is the only even number: 9,12,15? Number only.', '12'],
        ['Extract only the domain from team@example.org.', 'example.org'],
        ['Return only the region in this record: region=West, total=13.', 'West'],
        ['Return only the tracking code from: shipment ID AB-197 is delayed.', 'AB-197'],
        ['Given the CSV row Sam,blue,4 and headers name,color,count, give only color.', 'blue'],
        ['Convert 90 minutes to seconds. Digits only.', '5400'],
        ['Return only 8 times 7 as digits.', '56'],
        ['Return the third month as an English month name only.', 'March'],
        ...Array.from({length: 6}, (_,i) => [
            ['Stock starts at ' + (45+i) + ', ships 8 and receives 13. Ending inventory? Digits only.', String(50+i)],
            ['Orders are ' + (10+i) + ' on Monday and ' + (22+i) + ' on Tuesday. Total? Digits only.', String(32+2*i)],
            ['A carton has ' + (4+i) + ' packs of 7. How many items? Digits only.', String((4+i)*7)],
            ['Invoice amount is ' + (200+10*i) + ' dollars. Give only the 10 percent discount in dollars as digits.', String(20+i)],
            ['The ticket is ' + (i%2 ? 'resolved' : 'pending') + '. Return done for resolved and open for pending. One word.', i%2 ? 'done' : 'open']
        ]).flat(),
    ],
};

export function evaluate(suite, records) {
    const cases = journeys[suite];
    const matches = cases.map(([question, expected], index) => {
        const entry = records[index];
        const reply = entry?.reply?.replace(/<think>[\s\S]*?<\/think>/g,'').trim().replace(/\.$/, '').toLowerCase();
        const valid = entry?.outcome === 'ok' && entry.question === question && entry.prompt_index === index &&
            !!entry.chat_id && !!entry.model && Array.isArray(entry.tool_calls) && entry.tool_calls.length === 0;
        return { id: suite + '-' + (index + 1), expected, actual: reply, valid, correct: valid && reply === expected.toLowerCase() };
    });
    const distinct = new Set(records.map(r => r.chat_id)).size;
    const pass = records.length === cases.length && distinct === (suite === 'continuity' ? 1 : cases.length)
        && matches.every(m => m.valid)
        && matches.filter(m => m.correct).length >= Math.ceil(cases.length * (suite === 'quality' ? 0.95 : 1));
    return { pass, matches };
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
    const [, , executable, suite = 'smoke', model] = process.argv;
    if (!executable || !Object.hasOwn(journeys, suite)) throw Error('Expected app executable, smoke|continuity|quality and model alias');
    const bin = resolve(executable);
    const hash = createHash('sha256');
    for await (const data of createReadStream(bin)) hash.update(data);
    const work = mkdtempSync(join(tmpdir(), 'plugable-journey-'));
    console.log('Evidence directory', work);
    const replies = join(work, 'replies.jsonl');
    const prompts = join(work, 'questions.json');
    const [first, ...rest] = journeys[suite].map(c => c[0]);
    writeFileSync(prompts, JSON.stringify(rest));
    const args = ['--hidden','--ephemeral','--initial-prompt',first,'--reply-file',replies,'--exit-after-reply',
        '--reply-timeout-secs', '360', '--chat-home', join(work, 'profile')];
    if (rest.length) args.push('--prompts-file',prompts);
    if (suite === 'continuity') args.push('--same-chat');
    if (model) args.push('--model',model);
    const env = Object.fromEntries(Object.entries(process.env).filter(([name]) => !name.startsWith('PLUGABLE_')));
    const result = spawnSync(bin, args, { env, stdio:'ignore', timeout: 370000 * journeys[suite].length });
    const records = existsSync(replies) ? readFileSync(replies,'utf8').trim().split('\n').filter(Boolean).map(line => JSON.parse(line)) : [];
    const {pass,matches} = evaluate(suite,records);
    const report = {suite, executableSha256:hash.digest('hex'), platform:platform(), arch:arch(), os:release(),
        models:[...new Set(records.map(r => r.model))], status:result.status, signal:result.signal, error:result.error?.message,
        pass:pass && result.status === 0, matches};
    writeFileSync(join(work,'report.json'), JSON.stringify(report,null,2));
    console.log(JSON.stringify({...report, matches:matches.filter(m => !m.correct).slice(0,3)}));
    if (!report.pass) process.exitCode = 1;
}
