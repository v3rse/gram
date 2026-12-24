# Writing practice demo

Load `gram-demo.js` as an ES module and put readable fallback content inside `<gram-demo>`.
Resolve the module path from the page that embeds it. For a page at the root of `site/`:

```html
<script type="module" src="./demo/gram-demo.js"></script>
<gram-demo>
  <section aria-label="Writing practice example">
    <h2>Writing practice</h2>
    <p>Scripted example</p>
    <p>Draft: Can you send teh notes?</p>
    <p>Accept: Can you send the notes?</p>
    <p>Keep leaves the draft as typed. Undo restores the original word.</p>
  </section>
</gram-demo>
```

The component replaces the visible fallback when the script loads. It takes the available width up to 840 px and supports widths down to 280 px. Serve the HTML and module as static files. The demo uses a fixed message and sends and saves no data. It uses no remote assets, libraries, or build step.

## What the example shows

Start completes the draft and shows a spelling offer for `teh` → `the`. Accept changes the word. Keep preserves the original and Undo restores it. Replay starts a fresh offer. With the example draft focused, Enter accepts, Esc keeps, and Ctrl+Z (⌘Z on macOS) undoes. Each action also has a button. The example uses no animation.

This follows Settings → Writing → Try it here with Live spelling on and Quiet hints set to 1.2 seconds. Completing `teh` with a space generates the offer, which stays attached as the rest of the draft appears. The orb sits next to the Practice title. Keep and Undo leave that occurrence alone when Quiet hints runs its next check. With this draft, the check reports “Nothing to fix” after each choice. The demo holds the offer until the visitor chooses. In the app, an unanswered offer gives way to the paused check after two pause intervals.

See the app’s [Writing practice code and tests](../../crates/gram-shell/src/settings/writing.rs), [live spelling tests](../../crates/gram-core/src/live_spelling.rs), and [pause settings](../../crates/gram-core/src/always_on.rs).

## Local verification

Use [example.html](example.html) as the standalone fixture on any static host. The browser test serves the same fixture inside Playwright and blocks other requests. It covers the buttons, keyboard, touch, reduced motion, narrow layout, and fallback.

Run the test with Node and an existing Playwright installation with Chromium. If Playwright lives outside the checkout, set `GRAM_PLAYWRIGHT_MODULE` to its absolute `index.mjs` path. Set `GRAM_BROWSER` to a Chromium executable if you use a system browser. If you need screenshots, set `GRAM_DEMO_PROOF` to a private directory outside the checkout.

```sh
node --test --test-timeout=20000 site/demo/gram-demo.test.mjs
```
