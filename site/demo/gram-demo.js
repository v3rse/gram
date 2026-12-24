const PAUSE_MS = 1200;
const ORB_PIXELS = [
  '01210',
  '11311',
  '23432',
  '11311',
  '01210',
].join('');

const template = document.createElement('template');
template.innerHTML = `
  <style>
    :host {
      display: block;
      max-inline-size: 840px;
      min-inline-size: 0;
      margin-inline: auto;
      color: #171b24;
      color-scheme: light;
      font: 1rem/1.5 system-ui, sans-serif;
      --mono: ui-monospace, SFMono-Regular, Consolas, monospace;
    }

    *, *::before, *::after { box-sizing: border-box; }
    [hidden] { display: none !important; }

    .practice {
      container-type: inline-size;
      border: 1px solid #dedcd5;
      border-radius: 20px;
      background: #f3f1ec;
      box-shadow: 0 16px 42px -26px #30271845;
    }

    .header, .footer {
      display: flex;
      flex-wrap: wrap;
      align-items: center;
      justify-content: space-between;
      column-gap: 12px;
      padding-inline: clamp(12px, 4cqi, 28px);
    }

    .header {
      min-block-size: 58px;
      padding-block: 10px;
    }

    .title {
      display: flex;
      align-items: center;
      gap: 10px;
      margin: 0;
      font-size: .9375rem;
      font-weight: 650;
    }

    .orb {
      position: relative;
      flex: 0 0 20px;
      block-size: 20px;
      display: grid;
      grid-template: repeat(5, 2px) / repeat(5, 2px);
      gap: 1px;
      place-content: center;
      border: 1px solid #e4f6ffb8;
      border-radius: 50%;
      background:
        radial-gradient(ellipse at 58% 100%, #6ae7ffeb, #3b86feb8 38%, transparent 64%),
        radial-gradient(circle at 41% 30%, #97d8ff, #398fff 49%, #1440b0 75%, #092a74);
      box-shadow: inset 0 -2px 3px #08195670, 0 0 5px #5799ffc4, 0 1px 3px #08173633;
    }

    .orb::after {
      position: absolute;
      inset: 0;
      border-radius: inherit;
      background: radial-gradient(ellipse 46% 30% at 37% 21%, #ffffffe8, transparent 83%);
      content: '';
    }

    .orb [data-light='1'] { background: #e4f6ff38; }
    .orb [data-light='2'] { background: #e4f6ff82; }
    .orb [data-light='3'] { background: #effcffe6; }
    .orb [data-light='4'] { background: #faf5eb; }

    .caption {
      margin: 0;
      color: #575c66;
      font-size: .8125rem;
    }

    .paper {
      display: grid;
      gap: clamp(18px, 6cqi, 42px);
      margin-inline: clamp(8px, 2cqi, 16px);
      padding: clamp(12px, 4cqi, 28px);
      border: 1px solid #e8e4db;
      border-radius: 13px;
      background: #fffefa;
    }

    .draft {
      margin: 0;
      min-block-size: 2lh;
      padding-block-start: clamp(6px, 2cqi, 14px);
      border-radius: 4px;
      font-size: clamp(1.375rem, 1rem + 2.8cqi, 2.375rem);
      font-weight: 500;
      letter-spacing: -.032em;
      line-height: 1.24;
      overflow-wrap: anywhere;
    }

    .draft:focus-visible, .replay:focus-visible {
      outline: 2px solid #265ac2;
      outline-offset: 3px;
    }

    .word[data-mark='offer'] {
      text-decoration: underline wavy #af472b;
      text-decoration-thickness: .065em;
      text-underline-offset: .17em;
    }

    .word[data-mark='accepted'] {
      border-radius: .16em;
      background: #e4eeff;
      color: #183e88;
    }

    .controls {
      display: flex;
      flex-wrap: wrap;
      align-items: center;
      justify-content: space-between;
      gap: 8px 18px;
      min-inline-size: 0;
      min-block-size: 86px;
      padding: 10px 12px;
      border: 1px solid #353d4c;
      border-radius: 12px;
      color: #f1f5fd;
      background: linear-gradient(155deg, #292f3b, #151921 76%);
      box-shadow: 0 8px 20px #12182722, inset 0 1px 0 #ffffff12;
    }

    .status { flex: 1 1 11rem; }
    .status p { margin: 0; }
    .status-title { font-weight: 650; }
    .status-detail { color: #c3ccdd; font-size: .8125rem; }
    .status-title[data-offer] { font-family: var(--mono); }

    .actions {
      display: flex;
      flex-wrap: wrap;
      gap: 6px;
    }

    button {
      min-block-size: 44px;
      min-inline-size: 44px;
      padding: 6px 12px;
      border: 1px solid #5b677b;
      border-radius: 7px;
      color: inherit;
      background: #303948;
      font: 650 .875rem/1.35 system-ui, sans-serif;
      cursor: pointer;
    }

    button:hover { background: #414c60; }
    button:focus-visible { outline: 2px solid #b1ccff; outline-offset: 2px; }
    .primary { border-color: #b7d1ff; background: #b7d1ff; color: #172a48; }
    .primary:hover { background: #d3e2ff; }

    kbd {
      margin-inline-start: 4px;
      padding: 2px 4px;
      border-radius: 3px;
      color: inherit;
      background: #a7bee62b;
      font: 600 .6875rem/1.5 var(--mono);
      white-space: nowrap;
    }
    .primary kbd { background: #1d458f1c; }

    .footer { min-block-size: 52px; }
    .replay { padding-inline: 8px; border-color: transparent; background: transparent; }
    .replay:hover { background: #e9e6de; }

    @container (max-width: 420px) {
      .controls { min-block-size: 122px; }
      .actions button { padding-inline: 8px; }
    }

    @container (min-width: 575px) {
      .controls { justify-self: end; inline-size: min(100%, 30rem); }
    }

    @media (forced-colors: active) {
      .word[data-mark='accepted'] { color: HighlightText; background: Highlight; }
      .draft:focus-visible, .replay:focus-visible, button:focus-visible { outline-color: Highlight; }
      .orb { forced-color-adjust: none; }
    }
  </style>
  <section class="practice" aria-label="Writing practice">
    <header class="header">
      <h2 class="title">
        <span class="orb" aria-hidden="true">${Array.from(ORB_PIXELS, (light) => `<i data-light="${light}"></i>`).join('')}</span>
        <span>Writing practice</span>
      </h2>
      <p class="caption">Scripted example</p>
    </header>
    <div class="paper">
      <div class="draft" role="group" aria-label="Sample draft" aria-describedby="draft-text">
        <span id="draft-text">Can you send <span class="word">teh</span><span class="ending"></span></span>
      </div>
      <div class="controls">
        <div class="status" role="status" aria-atomic="true">
          <p class="status-title"></p>
          <p class="status-detail"></p>
        </div>
        <div class="actions">
          <button type="button" class="primary" data-action="start">Start example</button>
          <button type="button" class="primary" data-action="accept" hidden>Accept <kbd aria-hidden="true">Enter</kbd></button>
          <button type="button" data-action="keep" hidden>Keep <kbd aria-hidden="true">Esc</kbd></button>
          <button type="button" data-action="undo" hidden>Undo <kbd class="undo-key" aria-hidden="true">Ctrl+Z</kbd></button>
        </div>
      </div>
    </div>
    <footer class="footer">
      <p class="caption">Live spelling · Quiet hints</p>
      <button type="button" class="replay" data-action="replay" hidden><span aria-hidden="true">↻</span> Replay</button>
    </footer>
  </section>
`;

const RESULTS = {
  idle: ['Try a spelling suggestion', 'Finish the sample draft to see the suggestion.'],
  offer: ['teh → the', 'Accept the fix or keep the original word.'],
  accepted: ['teh → the accepted', 'Quiet hints checks after the pause.'],
  kept: ['Original word kept', 'Quiet hints checks after the pause.'],
  undone: ['Original word restored', 'Quiet hints checks after the pause.'],
};
const NEXT = { start: 'offer', replay: 'offer', accept: 'accepted', keep: 'kept', undo: 'undone' };

class GramDemo extends HTMLElement {
  #state = 'idle';
  #checked = false;
  #timer;
  #draft;
  #word;
  #ending;
  #title;
  #detail;
  #buttons;

  constructor() {
    super();
    const root = this.attachShadow({ mode: 'open' });
    root.append(template.content.cloneNode(true));
    this.#draft = root.querySelector('.draft');
    this.#word = root.querySelector('.word');
    this.#ending = root.querySelector('.ending');
    this.#title = root.querySelector('.status-title');
    this.#detail = root.querySelector('.status-detail');
    this.#buttons = Object.fromEntries(
      Array.from(root.querySelectorAll('button'), (button) => [button.dataset.action, button]),
    );
    if (/Mac/.test(navigator.platform)) {
      root.querySelector('.undo-key').textContent = '⌘Z';
      root.querySelector('[data-action="accept"] kbd').textContent = 'Return';
    }
    root.addEventListener('click', (event) => {
      const button = event.target.closest('button');
      if (button && !button.hidden) this.#act(button.dataset.action);
    });
    this.#draft.addEventListener('keydown', (event) => {
      if (event.isComposing || event.repeat || event.shiftKey || event.altKey) return;
      let action;
      if ((event.ctrlKey || event.metaKey) && event.key.toLowerCase() === 'z') action = 'undo';
      if (!event.ctrlKey && !event.metaKey && event.key === 'Enter') action = 'accept';
      if (!event.ctrlKey && !event.metaKey && event.key === 'Escape') action = 'keep';
      if (!action || this.#buttons[action].hidden) return;
      event.preventDefault();
      this.#act(action);
    });
    this.#render();
  }

  connectedCallback() {
    if (this.#state !== 'idle' && this.#state !== 'offer' && !this.#checked) this.#checkAfterPause();
  }

  disconnectedCallback() {
    clearTimeout(this.#timer);
  }

  #act(action) {
    clearTimeout(this.#timer);
    this.#checked = false;
    this.#state = NEXT[action];
    this.#render();
    this.#draft.focus();
    if (this.#state !== 'offer') this.#checkAfterPause();
  }

  #checkAfterPause() {
    this.#timer = setTimeout(() => {
      this.#checked = true;
      this.#renderStatus();
    }, PAUSE_MS);
  }

  #render() {
    const idle = this.#state === 'idle';
    const offer = this.#state === 'offer';
    const accepted = this.#state === 'accepted';
    this.#draft.tabIndex = idle ? -1 : 0;
    this.#word.textContent = accepted ? 'the' : 'teh';
    this.#word.dataset.mark = offer ? 'offer' : accepted ? 'accepted' : '';
    this.#ending.textContent = idle ? '' : ' notes?';

    this.#buttons.start.hidden = !idle;
    this.#buttons.accept.hidden = !offer;
    this.#buttons.keep.hidden = !offer;
    this.#buttons.undo.hidden = !accepted;
    this.#buttons.replay.hidden = idle;
    this.#renderStatus();
  }

  #renderStatus() {
    const [title, detail] = RESULTS[this.#state];
    this.#title.textContent = this.#checked ? 'Nothing to fix' : title;
    this.#title.toggleAttribute('data-offer', this.#state === 'offer');
    this.#detail.textContent = this.#checked ? `${title}.` : detail;
  }
}

if (!customElements.get('gram-demo')) customElements.define('gram-demo', GramDemo);
