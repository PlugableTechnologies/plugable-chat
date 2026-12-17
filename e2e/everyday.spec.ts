import { test, expect, type Page } from '@playwright/test';
import { openApp, callsTo, emit } from './support/tauri-mock';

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
    expect(await callsTo(page,'get_system_prompt_preview')).toHaveLength(0);
});

test('DB-01 inspect SQLite tables before testing and enabling a connection', async ({page}) => {
    await openApp(page, {responses:{
        choose_sqlite_source:{name:'Books',tables:['fiction','authors'],args:['--tools-file','fixture.yaml','--stdio']},
        test_mcp_server_config:[{name:'sqlite-sql'}]
    }});
    await button(page, 'Connect data').click();
    await button(page, 'Open SQLite file').click();
    await expect(page.getByText('fiction, authors')).toBeVisible();
    expect(await callsTo(page, 'update_database_toolbox_config')).toHaveLength(0);
    await button(page, 'Test and connect database').click();
    await expect.poll(async () => (await callsTo(page,'update_database_toolbox_config')).length).toBe(1);
    expect((await callsTo(page,'update_database_toolbox_config'))[0].args).toMatchObject({
        config: { enabled:true, sources:[{kind:'sqlite',name:'Books',enabled:true,auto_approve_tools:false}] }
    });
});
