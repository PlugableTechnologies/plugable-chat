import { test, expect, type Page } from '@playwright/test';
import { openApp, callsTo, emit } from './support/tauri-mock';

import catalog from '../scripts/ci/journeys.json' with { type: 'json' };

test.beforeEach(async ({}, info) => {
    const id = info.title.split(' ')[0];
    const scenario = catalog.scenarios[id as keyof typeof catalog.scenarios];
    expect(scenario, 'Missing journey ' + id).toBeDefined();
    info.annotations.push({ type: 'browser coverage', description: id + ' · ' + scenario.expected });
});

const button = (page: Page, name: string) => page.getByRole('button', { name, exact: true });
test('SETUP-01 draft during setup without a welcome conversation', async ({ page }) => {
    await openApp(page, { startup: 'failed-while-downloading' });
    const draft = page.getByTestId('chat-input-textarea');
    await draft.fill('Keep my question');
    await expect(page.getByTestId('chat-send-button')).toBeDisabled();
    await page.locator('.chat-sources-button').click();
    await expect(page.locator('.settings-sources')).toBeVisible();
    await expect(draft).toHaveValue('Keep my question');
    await expect(page.getByText('Welcome to Plugable Chat!')).toHaveCount(0);
});
test('MCP-02 open Sources from the keyboard during setup', async ({ page }) => {
    await openApp(page, { startup: 'failed-while-downloading' });
    const source = page.locator('.sidebar-sources-button');
    await source.focus();
    await expect(source).toBeFocused();
    await page.keyboard.press('Enter');
    await expect(button(page, 'Advanced')).toBeVisible();
    await expect(button(page, 'Import JSON')).toBeEnabled();
    await expect(button(page, 'Open SQLite file')).toBeEnabled();
});
test('SETUP-02 developer controls are opt-in and survive reload', async ({ page }) => {
    await openApp(page);
    await page.locator('.sidebar-settings-button').click();
    await button(page, 'Advanced').click();
    await expect(button(page, 'System Prompt')).toHaveCount(0);
    await page.getByLabel('Developer mode').check();
    await expect(button(page, 'System Prompt')).toBeVisible();
    await page.getByLabel('Theme').selectOption('dark');
    await page.reload();
    await expect(page.locator('html')).toHaveClass(/chat-dark/);
    await page.locator('.sidebar-settings-button').click();
    await expect(button(page, 'Interfaces')).toBeVisible();
});
test('SETUP-03 launch options are session-only', async ({ page }) => {
    await openApp(page, { launchOverrides: { developer_mode: true, theme: 'dark', open_settings: 'advanced' } });
    await expect(page.getByLabel('Developer mode')).toBeChecked();
    await expect(page.getByLabel('Developer mode')).toBeDisabled();
    expect(await page.evaluate(() => localStorage.getItem('chat.developer'))).toBeNull();
});
test('MCP-01 reviewing a command does not run it and discovery precedes saving', async ({ page }) => {
    await openApp(page, { responses: { test_mcp_server_config: [{ name: 'lookup', description: 'Look up a book' }] } });
    await button(page, 'Connect data').click();
    await button(page, 'Import JSON').click();
    await page.getByLabel('MCP configuration').fill('{"mcpServers":{"Books":{"command":"books","args":["--local"]}}}');
    await button(page, 'Review connection').click();
    await expect(page.getByText(/Testing runs this program/)).toBeVisible();
    expect(await callsTo(page, 'test_mcp_server_config')).toHaveLength(0);
    await button(page, 'Test connection').click();
    await expect(page.getByText(/Look up a book/)).toBeVisible();
    expect(await callsTo(page, 'add_mcp_server')).toHaveLength(0);
    await button(page, 'Save and connect').click();
    await expect(page.getByText(/Books connected/)).toBeVisible();
    expect((await callsTo(page, 'update_mcp_server'))[0].args).toMatchObject({
        config: { name: 'Books', enabled: true, auto_approve_tools: false }
    });
});
test('MCP-02 failed discovery preserves input and leaves no saved connection', async ({ page }) => {
    await openApp(page, { responses: { test_mcp_server_config: { __error: 'Server unavailable' } } });
    await page.locator('.sidebar-sources-button').click();
    await page.getByLabel('Connection name').fill('Books');
    await page.getByLabel('MCP server URL').fill('https://example.org/mcp');
    await button(page, 'Review connection').click();
    await button(page, 'Test connection').click();
    await expect(page.getByRole('alert')).toContainText('Server unavailable');
    await button(page, 'Edit').click();
    await expect(page.getByLabel('Connection name')).toHaveValue('Books');
    expect(await callsTo(page, 'add_mcp_server')).toHaveLength(0);
});

test('CHAT-01 ordinary drafts survive restart and temporary drafts never replace them', async ({page}) => {
    await openApp(page);
    const input = page.getByTestId('chat-input-textarea');
    await input.fill('ordinary draft');
    await page.reload();
    await expect(input).toHaveValue('ordinary draft');
    await button(page, 'Temporary chat').click();
    await expect(input).toHaveValue('');
    await input.fill('sensitive draft');
    await expect(page.getByText(/Excluded from chat history/)).toBeVisible();
    expect(await page.evaluate(() => JSON.stringify(localStorage))).not.toContain('sensitive draft');
    await page.reload();
    await expect(input).toHaveValue('ordinary draft');
});

test('CHAT-02 regenerate forks the transcript without the old reply or hidden reasoning', async ({page}) => {
    await openApp(page, {responses: {
        get_all_chats: [{id:'original', title:'Old question', pinned:false, preview:'', score:0}],
        load_chat: JSON.stringify([{role:'user',content:'Question'}, {role:'assistant',content:'<think>hidden thought</think>Visible reply',system_prompt:'hidden prompt'}])
    }});
    await page.getByText('Old question').click();
    await expect(page.getByText('Visible reply')).toBeVisible();
    await expect(page.getByText('hidden thought')).toHaveCount(0);
    await expect(page.getByText('System prompt')).toHaveCount(0);
    await button(page, 'Export Markdown').click();
    expect((await callsTo(page, 'export_chat_content'))[0].args).toEqual({
        format: 'md', content: '## You\n\nQuestion\n\n## Assistant\n\nVisible reply'
    });
    await emit(page, 'model-state-changed', { state: 'ready', model_id: 'qwen3.5-4b' });
    await button(page,'Regenerate').click();
    await expect(page.getByTestId('chat-input-textarea')).toHaveValue('Question');
    await page.getByTestId('chat-send-button').click();
    await expect.poll(async () => (await callsTo(page,'chat')).length).toBe(1);
    const request = (await callsTo(page,'chat'))[0].args;
    expect(request).toMatchObject({ message:'Question', history:[] });
    expect(request).not.toMatchObject({ chatId:'original' });
    await expect(button(page,'Original · Old question')).toBeVisible();
    await button(page,'Original · Old question').click();
    await expect(page.getByRole('navigation',{name:'Conversation versions'})).toContainText('Branch 1');
    expect(await callsTo(page,'get_system_prompt_preview')).toHaveLength(0);
});

test('DB-01 inspect SQLite tables before connecting, with no component to install', async ({page}) => {
    await openApp(page, {responses:{
        choose_sqlite_source:{name:'Books',tables:['fiction','authors'],args:['--tools-file','fixture.yaml','--stdio']}
    }});
    await button(page, 'Connect data').click();
    await button(page, 'Open SQLite file').click();
    await expect(page.getByText('fiction, authors')).toBeVisible();
    expect(await callsTo(page, 'update_database_toolbox_config')).toHaveLength(0);
    await button(page, 'Connect database').click();
    await expect.poll(async () => (await callsTo(page,'update_database_toolbox_config')).length).toBe(1);
    // A PC that blocks unknown programs must never be asked to fetch or start one for a SQLite file.
    for (const outside of ['install_toolbox','test_mcp_server_config'])
        expect(await callsTo(page, outside)).toHaveLength(0);
    expect((await callsTo(page,'update_database_toolbox_config'))[0].args).toMatchObject({
        config: { enabled:true, sources:[{kind:'sqlite',name:'Books',enabled:true,auto_approve_tools:false}] }
    });
});

test('MCP-03 online recovery refreshes a remote connection without repeating a tool call', async ({page}) => {
    await openApp(page, {
        responses: {
            get_settings: {mcp_servers:[{id:'remote',name:'Books',enabled:true,transport:{type:'http',url:'https://example.org/mcp'},args:[],env:{}}],
                database_toolbox:{enabled:false,sources:[]}, always_on_rag_paths:[], always_on_builtin_tools:[],always_on_mcp_tools:[],always_on_tables:[]},
            refresh_mcp_server:[{name:'lookup',description:'Look up a book'}]
        }
    });
    await page.locator('.sidebar-sources-button').click();
    await expect(button(page,'Reconnect')).toBeVisible();
    await page.evaluate(() => window.dispatchEvent(new Event('online')));
    await expect(page.getByText('1 tool')).toBeVisible();
    expect(await callsTo(page,'refresh_mcp_server')).toHaveLength(1);
    expect(await callsTo(page,'call_mcp_tool_directly')).toHaveLength(0);
    expect(await callsTo(page,'execute_mcp_tool')).toHaveLength(0);
});

test('SETUP-05 The sample store is added only on request', async ({page}) => {
    await openApp(page, { responses: { prepare_sample_store: {
        id:'embedded-demo', name:'Sample store', kind:'sqlite', transport:{type:'stdio'},
        args:[], env:{}, enabled:false
    } } });
    await button(page, 'Try sample data').click();
    await expect(button(page, 'Add sample store')).toBeVisible();
    expect(await callsTo(page,'prepare_sample_store')).toHaveLength(0);
    await button(page, 'Add sample store').click();
    await expect(page.getByText('Sample store', {exact:true})).toBeVisible();
    await expect(button(page, 'Add sample store')).toHaveCount(0);
    expect(await callsTo(page,'prepare_sample_store')).toHaveLength(1);
    expect(await callsTo(page,'update_database_toolbox_config')).toHaveLength(0);
});

test('HISTORY-01 restore from Trash and undo without deleting the original', async ({page}) => {
    await openApp(page, {responses:{get_all_chats:[{id:'saved',title:'Juniper',preview:'',pinned:false,score:0}]}});
    await button(page,'Options for Juniper').click();
    await button(page,'Delete').click();
    await expect(button(page,'Juniper')).toHaveCount(0);
    await button(page,'Undo').click();
    await button(page,'Options for Juniper').click();
    await button(page,'Delete').click();
    await page.reload();
    await button(page,'Trash (1)').click();
    await button(page,'Restore').click();
    await expect(button(page,'Juniper')).toBeVisible();
    await page.getByPlaceholder('Search chats').fill('zebra');
    await expect(page.getByText('No matching chats')).toBeVisible();
    expect(await callsTo(page,'delete_chat')).toHaveLength(0);
});

test('HISTORY-01 Trash and Archived count only chats that still exist', async ({page}) => {
    await page.addInitScript(() => {
        localStorage.setItem('chat.trash', JSON.stringify(['gone-1', 'gone-2']));
        localStorage.setItem('archivedChats', JSON.stringify(['gone-3']));
    });
    await openApp(page, {responses:{get_all_chats:[{id:'saved',title:'Juniper',preview:'',pinned:false,score:0}]}});
    await expect(button(page,'Juniper')).toBeVisible();
    await expect(button(page,'Archived (0)')).toBeVisible();
    await expect(page.getByRole('button',{name:/^Trash/})).toHaveCount(0);
    await button(page,'Archived (0)').click();
    await expect(page.getByText('No archived chats')).toBeVisible();
});

test('FILE-02 dropped spreadsheet requires review and a restored draft does not reread it silently', async ({page}) => {
    const path = '/fixtures/quarterly-orders.csv';
    await openApp(page, {responses:{parse_tabular_headers:{
        file_name:'quarterly-orders.csv', file_path:path, headers:['amount'], row_count:2
    }}});
    await page.getByLabel('Message', {exact:true}).fill('Total the orders');
    await emit(page, 'tauri://drag-drop', {paths:[path]});
    await expect(page.getByText(path)).toBeVisible();
    expect(await callsTo(page,'parse_tabular_headers')).toHaveLength(0);
    await button(page,'Review and attach files').click();
    await expect(page.locator('.tabular-file-pill')).toContainText('2 rows');
    await expect(page.locator('.tabular-file-pill')).toContainText('quarterly-orders.csv');
    await page.reload();
    await expect(page.getByText(path)).toBeVisible();
    await expect(page.getByLabel('Message',{exact:true})).toHaveValue('Total the orders');
    expect(await callsTo(page,'parse_tabular_headers')).toHaveLength(0);
    await button(page,'Review and attach files').click();
    await page.getByTitle('Remove quarterly-orders.csv').click();
    await page.reload();
    await expect(button(page,'Review and attach files')).toHaveCount(0);
});

test('FILE-01 an attached document shows its name, is counted, and Clear removes it', async ({page}) => {
    await openApp(page, {responses:{
        process_rag_documents:{total_chunks:3,files_processed:1,cache_hits:0,file_errors:[]}, clear_rag_context:true
    }});
    await emit(page, 'tauri://drag-drop', {paths:['/fixtures/a/long/folder/harbor-plan.pdf']});
    await button(page,'Review and attach files').click();
    await expect(page.locator('.rag-file-pill')).toContainText('harbor-plan.pdf');
    await expect(button(page,'Attach files')).toContainText('1');
    await button(page,'Clear').click();
    await expect(page.locator('.rag-file-pill')).toHaveCount(0);
});

test('FILE-01 a file chosen in Settings is read in every chat, and not after it is removed', async ({page}) => {
    await openApp(page, {responses:{
        'plugin:dialog|open':['/fixtures/a/handbook.docx'],
        process_rag_documents:{total_chunks:1,files_processed:1,cache_hits:0,file_errors:[]},
        search_rag_context:[{source_file:'/fixtures/a/handbook.docx',id:'p',chunk_index:0,content:'Meet at the blue shed.',score:0.9}],
        remove_rag_file:{chunks_removed:1,remaining_chunks:0}
    }});
    await emit(page, 'model-state-changed', { state: 'ready', model_id: 'qwen3.5-4b' });
    await page.locator('.sidebar-settings-button').click();
    await button(page,'Files').click();
    await button(page,'Add Files').click();
    await expect(page.getByText('1 path set to always-on')).toBeVisible();
    await button(page,'Close settings').click();
    await page.getByTestId('chat-input-textarea').fill('Where do new volunteers meet?');
    await page.getByTestId('chat-send-button').click();
    await expect.poll(async () => JSON.stringify(await callsTo(page,'chat'))).toContain('Meet at the blue shed.');
    expect(JSON.stringify(await callsTo(page,'process_rag_documents'))).toContain('handbook.docx');
    await page.locator('.sidebar-settings-button').click();
    await button(page,'Files').click();
    await page.getByTitle('Remove from always-on').click();
    await expect(page.getByText('No always-on files configured')).toBeVisible();
    expect(await callsTo(page,'remove_rag_file')).toHaveLength(1);
});

test('FILE-01 inspect retrieved passages and catch mismatched scalar answers', async ({page}) => {
    await openApp(page, {responses:{
        get_all_chats:[{id:'source',title:'Check answer',preview:'',pinned:false,score:0}],
        load_chat:JSON.stringify([
            {role:'user',content:'How many books?'},
            {role:'assistant',content:'117 books.', ragChunks:[
                {source_file:'/fixtures/books.md', id:'passage', chunk_index:2, content:'Juniper owns 17 books.',score:0.91}
            ], toolCalls:[{id:'1',tool:'sql_select',server:'builtin',arguments:{},isError:false,
                result:JSON.stringify({success:true,columns:['total'],rows:[[17]],row_count:1})}]}
        ])
    }});
    await button(page,'Check answer').click();
    await expect(page.getByText(/The query returned 17/)).toBeVisible();
    await page.getByText(/1 document chunk used/).click();
    await page.getByText('books.md · passage 3').click();
    await expect(page.getByText('Juniper owns 17 books.')).toBeVisible();
});

test('MCP-01 Attach Tool lists the tools of a connected server without opening Sources first', async ({page}) => {
    await openApp(page, {responses:{
        get_settings: {mcp_servers:[{id:'remote',name:'Books',enabled:true,transport:{type:'http',url:'https://example.org/mcp'},args:[],env:{}}],
            database_toolbox:{enabled:false,sources:[]}, always_on_rag_paths:[], always_on_builtin_tools:[],always_on_mcp_tools:[],always_on_tables:[]},
        sync_mcp_servers:[{server_id:'remote',success:true,error:null}],
        list_mcp_tools:[{name:'lookup',description:'Look up a book'}]
    }});
    await button(page,'Attach files').click();
    await page.getByText('Attach Tool',{exact:true}).click();
    const tool = page.getByRole('checkbox',{name:'lookup',exact:true});
    await tool.focus();
    await page.keyboard.press('Space');
    await expect(tool).toBeChecked();
});

test('DB-01 a lookup reported beside the text still shows its rows, chart and export', async ({page}) => {
    await openApp(page, {responses:{
        get_all_chats:[{id:'source',title:'City totals',preview:'',pinned:false,score:0}],
        load_chat:JSON.stringify([
            {role:'user',content:'How many customers are in each city?'},
            {role:'assistant',content:'Portland has the most.', toolCalls:[{id:'1',tool:'sql_select',server:'builtin',arguments:{},isError:false,
                result:JSON.stringify({success:true,columns:['city','total'],rows:[['Portland',122],['Tucson',100]],row_count:2})}]}
        ])
    }});
    await button(page,'City totals').click();
    await expect(page.getByText('2 rows returned')).toBeVisible();
    await expect(button(page,'Export CSV')).toBeVisible();
    await button(page,'Show chart').click();
    await expect(page.getByText('total by city · first 2 rows')).toBeVisible();
});

test('MCP-04 token discovery rejects invalid credentials and saves only after review', async ({page}) => {
    await openApp(page);
    await button(page, 'Connect data').click();
    await page.getByLabel('Connection name').fill('Remote books');
    await page.getByLabel('MCP server URL').fill('https://example.org/mcp');
    await button(page, 'Review connection').click();
    const input = page.getByLabel(/^Access token/);
    await expect(input).toHaveAttribute('type', 'password');
    await input.fill('wrong');
    await button(page, 'Test connection').click();
    await expect(page.getByRole('alert')).toContainText('Access denied');
    await expect(input).toHaveValue('wrong');
    expect(await callsTo(page, 'add_mcp_server')).toHaveLength(0);
    await input.fill('fixture-only');
    await button(page, 'Test connection').click();
    await expect(page.getByText(/Look up a book/)).toBeVisible();
    expect(await callsTo(page, 'save_mcp_access_token')).toHaveLength(0);
    await input.fill('different');
    await expect(button(page, 'Save and connect')).toHaveCount(0);
    await input.fill('fixture-only');
    await button(page, 'Test connection').click();
    await button(page, 'Save and connect').click();
    await expect(page.getByText(/Remote books connected/)).toBeVisible();
    await expect(button(page, 'Sign in again or replace token')).toBeVisible();
    expect(JSON.stringify(await callsTo(page, 'add_mcp_server'))).not.toContain('fixture-only');
    expect(await callsTo(page, 'save_mcp_access_token')).toHaveLength(1);
    expect(await page.evaluate(() => JSON.stringify(localStorage))).not.toContain('fixture-only');
});

test('MCP-04 browser sign-in requires review of the provider and the discovered tools', async ({page}) => {
    await openApp(page, {directToolBehavior:{ lookup:{ reply:'Juniper owns the books.' } }, responses:{
        discover_mcp_sign_in: 'https://id.example.org/',
        sign_in_mcp: {id:'one-time-reference', tools:[{name:'lookup',description:'Search books'}]}
    }});
    await button(page, 'Connect data').click();
    await page.getByLabel('Connection name').fill('Library');
    await page.getByLabel('MCP server URL').fill('https://example.org/mcp');
    await button(page, 'Review connection').click();
    await button(page, 'Find browser sign-in').click();
    await expect(page.getByText('https://id.example.org/')).toBeVisible();
    await expect(button(page, 'Sign in with browser')).toBeDisabled();
    expect(await callsTo(page,'sign_in_mcp')).toHaveLength(0);
    await page.getByLabel('Desktop client ID').fill('public-client');
    await button(page,'Sign in with browser').click();
    await expect(page.getByText(/Search books/)).toBeVisible();
    expect(await callsTo(page,'save_mcp_access_token')).toHaveLength(0);
    await button(page,'Save and connect').click();
    await expect(page.getByText('Library connected.', {exact:false})).toBeVisible();
    const save = (await callsTo(page,'save_mcp_access_token'))[0].args;
    expect(save).toMatchObject({ signInId:'one-time-reference' });
    expect(save).not.toHaveProperty('token');
    await button(page, 'Close settings').click();
    await page.getByTestId('direct-tool-select').selectOption({label:'Library - lookup'});
    await page.getByTestId('chat-input-textarea').fill('Who owns the books?');
    await page.getByTestId('chat-send-button').click();
    await expect(page.getByText('Juniper owns the books.')).toBeVisible();
    expect(await callsTo(page, 'call_mcp_tool_directly')).toHaveLength(1);
    expect(await callsTo(page, 'chat')).toHaveLength(0);
});

test('MCP-04 a server with a web address can be tested from its card', async ({page}) => {
    await openApp(page, {responses:{
        get_settings: {mcp_servers:[{id:'remote',name:'Books',enabled:false,transport:{type:'http',url:'https://example.org/mcp'},args:[],env:{}}],
            database_toolbox:{enabled:false,sources:[]}, always_on_rag_paths:[], always_on_builtin_tools:[],always_on_mcp_tools:[],always_on_tables:[]},
        test_mcp_server_config: [{name:'lookup',description:'Look up a book'}]
    }});
    await page.locator('.sidebar-settings-button').click();
    await button(page,'Tools').click();
    await button(page,'Details for Books').click();
    await page.getByRole('button',{name:'Test',exact:true}).click();
    await expect.poll(async () => (await callsTo(page,'test_mcp_server_config')).length).toBe(1);
});
