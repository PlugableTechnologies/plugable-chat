import { expect, test } from '@playwright/test';
import { callsTo, emit, openApp } from './support/tauri-mock';

// David (rc15): a network drop ended a turn badly and every later prompt failed. The backend now stops the
// turn cleanly (src-tauri/src/turn_failure.rs); these cases show what the chat screen does with that answer.
// The backend is a mock: whether the real engine stops is the Rust tests' and the fault harness's job.

async function askAndGetStopped(page: import('@playwright/test').Page, kind: 'network_dropped' | 'engine_error') {
    await openApp(page, { responses: { repair_engine: 'GPU acceleration ready (CUDA).' } });
    // The mock never says the engine is up; this is the event the real backend sends when it is.
    await emit(page, 'model-state-changed', { state: 'ready', model_id: 'qwen3.5-4b' });
    const box = page.getByTestId('chat-input-textarea');
    await box.fill('how many rows are there?');
    await page.getByTestId('chat-send-button').click();
    await expect.poll(async () => (await callsTo(page, 'chat')).length).toBe(1);
    await emit(page, 'chat-token', 'There are 3 rows and I was');
    await emit(page, 'chat-error', {
        error: 'The network connection was lost, so this answer was stopped. Press Retry when the connection is back.',
        kind,
        retryable: true,
        offerRepair: kind === 'engine_error',
    });
    await emit(page, 'chat-finished', null);
}

test.describe('a turn the backend stopped', () => {
    test('a network drop keeps the words so far, says what happened, and sends nothing until Retry is pressed', async ({ page }) => {
        await askAndGetStopped(page, 'network_dropped');
        const notice = page.locator('.chat-notice-bar');
        await expect(notice).toContainText('network connection was lost');
        await expect(page.getByText('There are 3 rows and I was')).toBeVisible();
        await page.waitForTimeout(500);
        expect((await callsTo(page, 'chat')).length, 'the turn must not restart by itself').toBe(1);
        await expect(notice.getByRole('button', { name: 'Repair engine' })).toHaveCount(0);

        await notice.getByRole('button', { name: 'Retry' }).click();
        await expect.poll(async () => (await callsTo(page, 'chat')).length).toBe(2);
        const second = (await callsTo(page, 'chat'))[1].args as { message: string };
        expect(second.message).toBe('how many rows are there?');
        // rc3 (Bob): each Retry left another copy of the question in the chat.
        await expect(page.getByText('how many rows are there?', { exact: true })).toHaveCount(1);
    });

    test('an engine error offers Repair engine, which runs the one-click repair', async ({ page }) => {
        await askAndGetStopped(page, 'engine_error');
        const notice = page.locator('.chat-notice-bar');
        await notice.getByRole('button', { name: 'Repair engine' }).click();
        await expect.poll(async () => (await callsTo(page, 'repair_engine')).length).toBe(1);
        await expect(notice).toContainText('Repair finished. GPU acceleration ready (CUDA).');
        await expect(notice.getByRole('button', { name: 'Retry' })).toBeVisible();
    });
});

test('a reasoning-only turn explains the failure and waits for a manual retry', async ({ page }) => {
    await openApp(page);
    await emit(page, 'model-state-changed', { state: 'ready', model_id: 'qwen3.5-4b' });
    await page.getByTestId('chat-input-textarea').fill('How many books?');
    await page.getByTestId('chat-send-button').click();
    await expect.poll(async () => (await callsTo(page, 'chat')).length).toBe(1);
    await emit(page, 'chat-token', 'Thinking Process: private unfinished draft');
    await emit(page, 'chat-error', {
        error: 'The model gave no answer. Retry your question or select another model.',
        kind: 'empty_answer', retryable: true, offerRepair: false,
    });
    await emit(page, 'chat-finished', null);
    const notice = page.locator('.chat-notice-bar');
    await expect(notice).toContainText('The model gave no answer');
    await expect(page.getByText(/private unfinished draft/)).toHaveCount(0);
    expect(await callsTo(page, 'chat')).toHaveLength(1);
    await notice.getByRole('button', { name: 'Retry' }).click();
    await expect.poll(async () => (await callsTo(page, 'chat')).length).toBe(2);
    const retry = (await callsTo(page, 'chat'))[1].args;
    expect(retry).toMatchObject({ message: 'How many books?' });
    expect(JSON.stringify(retry)).not.toContain('private unfinished draft');
});

test('Retry belongs to the question that failed and goes once another question is asked', async ({ page }) => {
    await askAndGetStopped(page, 'network_dropped');
    await expect(page.locator('.chat-notice-retry')).toBeVisible();
    await page.getByTestId('chat-input-textarea').fill('A different question');
    await page.getByTestId('chat-send-button').click();
    await expect.poll(async () => (await callsTo(page, 'chat')).length).toBe(2);
    await expect(page.locator('.chat-notice-retry')).toHaveCount(0);
});

test('Stop tells the app to stop and clears the waiting bar', async ({ page }) => {
    await openApp(page);
    await emit(page, 'model-state-changed', { state: 'ready', model_id: 'qwen3.5-4b' });
    await page.getByTestId('chat-input-textarea').fill('Write a story about a lighthouse');
    await page.getByTestId('chat-send-button').click();
    await expect.poll(async () => (await callsTo(page, 'chat')).length).toBe(1);
    await emit(page, 'chat-progress', { message: 'Generating response...' });
    await page.getByRole('button', { name: 'Stop generation' }).click();
    await expect.poll(async () => (await callsTo(page, 'cancel_generation')).length).toBe(1);
    // A number kept by the screen never matched the app's, so every Stop was ignored. No number may come back.
    expect((await callsTo(page, 'cancel_generation'))[0].args ?? {}).toEqual({});
    await expect(page.getByRole('button', { name: 'Stop generation' })).toHaveCount(0);
    await expect(page.getByText(/Generating response|Waiting for model/)).toHaveCount(0);
    // A blank space under the question looked like a fault (Stop, and Reject on a tool).
    await emit(page, 'chat-finished', null);
    await expect(page.getByText(/^No answer: this was stopped/)).toBeVisible();
});
