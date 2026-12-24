import assert from 'node:assert/strict';
import { mkdir, mkdtemp, readFile, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { test } from 'node:test';

const { chromium } = await import(process.env.GRAM_PLAYWRIGHT_MODULE ?? 'playwright');

// Fulfill just the fixture and module in the browser. No server or network access.
const exampleURL = 'https://gram.example/demo/example.html';
const original = 'Can you send teh notes?';
const corrected = 'Can you send the notes?';
const html = await readFile(new URL('./example.html', import.meta.url), 'utf8');

async function open(t, options = {}) {
  const runtime = await mkdtemp(join(tmpdir(), 'gram-demo-test-'));
  let browser;
  t.after(async () => {
    await browser?.close();
    await rm(runtime, { recursive: true, force: true });
  });
  browser = await chromium.launch({
    ...(process.env.GRAM_BROWSER && { executablePath: process.env.GRAM_BROWSER }),
    env: {
      ...process.env,
      DBUS_SESSION_BUS_ADDRESS: `unix:path=${join(runtime, 'nobus')}`,
      XDG_RUNTIME_DIR: runtime,
    },
  });
  const page = await browser.newPage(options);
  const unexpected = [];
  page.on('pageerror', (error) => unexpected.push(error.message));
  await page.route('**/*', async (route) => {
    switch (route.request().url()) {
      case exampleURL:
        return route.fulfill({ contentType: 'text/html', body: html });
      case new URL('./gram-demo.js', exampleURL).href:
        return route.fulfill({
          contentType: 'text/javascript',
          body: await readFile(new URL('./gram-demo.js', import.meta.url), 'utf8'),
        });
      default:
        unexpected.push(route.request().url());
        return route.abort();
    }
  });
  await page.goto(exampleURL);
  t.after(() => assert.deepEqual(unexpected, []));
  return page;
}

const button = (page, name) => page.getByRole('button', { name, exact: true });
const draft = (page) => page.getByRole('region', { name: 'Writing practice' }).locator('.draft');
const status = (page) => page.getByRole('status');

async function proof(page, name) {
  if (!process.env.GRAM_DEMO_PROOF) return;
  const directory = resolve(process.env.GRAM_DEMO_PROOF);
  await mkdir(directory, { recursive: true, mode: 0o700 });
  await page.locator('gram-demo').screenshot({
    path: join(directory, `${name}.png`),
    animations: 'disabled',
  });
}

test('pointer offers one change, writes it on Accept, checks after a pause and restores it on Undo', async (t) => {
  const page = await open(t, { viewport: { width: 1120, height: 700 } });
  await page.clock.install();
  await proof(page, '01-start');
  await button(page, 'Start example').click();
  assert.equal(await draft(page).innerText(), original);
  await proof(page, '02-offer');
  await button(page, 'Accept').click();
  assert.equal(await draft(page).innerText(), corrected);
  assert.match(await status(page).innerText(), /accepted/i);
  await page.clock.fastForward(700);
  assert.match(await status(page).innerText(), /after the pause/i);
  await page.clock.fastForward(500);
  assert.match(await status(page).innerText(), /Nothing to fix/);
  await proof(page, '03-accepted');
  await button(page, 'Undo').click();
  assert.equal(await draft(page).innerText(), original);
  await page.clock.fastForward(1200);
  assert.match(await status(page).innerText(), /Nothing to fix/);
  assert.equal(await button(page, 'Accept').count(), 0);
  await proof(page, '04-undone');
  await button(page, 'Replay').click();
  assert.equal(await draft(page).innerText(), original);
  assert.equal(await button(page, 'Accept').count(), 1);
});

test('keyboard can keep, replay, accept and undo without leaving the example', async (t) => {
  const page = await open(t);
  await page.clock.install();
  await page.keyboard.press('Tab');
  assert.ok(await button(page, 'Start example').evaluate((node) => node.matches(':focus')));
  await page.keyboard.press('Enter');
  assert.ok(await draft(page).evaluate((node) => node.matches(':focus')));
  await page.keyboard.press('Escape');
  assert.equal(await draft(page).innerText(), original);
  assert.match(await status(page).innerText(), /kept/i);
  await page.clock.fastForward(1200);
  assert.match(await status(page).innerText(), /Nothing to fix/);
  await page.keyboard.press('Tab');
  assert.ok(await button(page, 'Replay').evaluate((node) => node.matches(':focus')));
  await page.keyboard.press('Space');
  await page.keyboard.press('Enter');
  assert.equal(await draft(page).innerText(), corrected);
  await page.keyboard.press('Control+z');
  assert.equal(await draft(page).innerText(), original);
  await page.clock.fastForward(1200);
  assert.match(await status(page).innerText(), /Nothing to fix/);
});

test('touch and reduced motion work at 280 px without overflow or stale replay timers', async (t) => {
  const page = await open(t, {
    viewport: { width: 312, height: 660 },
    hasTouch: true,
    isMobile: true,
    reducedMotion: 'reduce',
  });
  await page.clock.install();
  await button(page, 'Start example').tap();
  assert.equal((await page.locator('gram-demo').boundingBox()).width, 280);
  assert.equal(await page.evaluate(() => document.documentElement.scrollWidth), 312);
  for (const name of ['Accept', 'Keep', 'Replay']) {
    const { width, height } = await button(page, name).boundingBox();
    assert.ok(width >= 44 && height >= 44, `${name} has a 44 px touch target`);
  }
  await proof(page, '05-narrow-reduced-motion');
  await button(page, 'Accept').tap();
  await button(page, 'Replay').tap();
  await page.clock.fastForward(2400);
  assert.match(await status(page).innerText(), /teh.*the/);
  assert.equal(await draft(page).innerText(), original);
  await button(page, 'Keep').tap();
  await page.clock.fastForward(1200);
  assert.match(await status(page).innerText(), /Nothing to fix/);
  assert.equal(await draft(page).innerText(), original);
});

test('without JavaScript the host shows both readings and guidance', async (t) => {
  const page = await open(t, { javaScriptEnabled: false });
  assert.ok(await page.getByText(`Draft: ${original}`, { exact: true }).isVisible());
  assert.ok(await page.getByText(`Accept: ${corrected}`, { exact: true }).isVisible());
  assert.ok(await page.getByText('Keep leaves the draft as typed. Undo restores the original word.').isVisible());
  await proof(page, '06-fallback');
});
