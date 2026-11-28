// Split-flap display (like at train stations), ported from SplitFlap.vue / SplitFlapDisplay.vue.
// Usage: <split-flap-display width="13" text="404 NOT FOUND"></split-flap-display>
// Changing the `text` attribute animates the flaps to the new text.

const ALPHABET = [..." ÄÖÜ0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ"];

const nextChar = (c) => ALPHABET[(ALPHABET.indexOf(c) + 1) % ALPHABET.length];

function stepsRemaining(current, target) {
  const ci = ALPHABET.indexOf(current);
  const ti = ALPHABET.indexOf(target);
  if (ti < 0 || ci < 0) return 1;
  return ti >= ci ? ti - ci : ALPHABET.length - ci + ti;
}

class SplitFlap {
  constructor(parent) {
    this.current = " ";
    this.target = " ";
    this.running = false;
    this.el = document.createElement("div");
    this.el.className = "split-flap";
    this.el.innerHTML =
      '<div><span class="bottom a"><span></span></span><span class="top b"></span>' +
      '<span class="top a"></span><span class="bottom b"><span></span></span></div>';
    [this.bottomA, this.topB, this.topA, this.bottomB] = [
      this.el.querySelector(".bottom.a > span"),
      this.el.querySelector(".top.b"),
      this.el.querySelector(".top.a"),
      this.el.querySelector(".bottom.b > span"),
    ];
    this.flapA = this.el.querySelector(".top.a");
    this.flapB = this.el.querySelector(".bottom.b");
    this.render();
    parent.appendChild(this.el);
  }

  render() {
    const next = nextChar(this.current);
    this.bottomA.textContent = this.topA.textContent = this.current;
    this.topB.textContent = this.bottomB.textContent = next;
  }

  setTarget(char) {
    this.target = ALPHABET.includes(char) ? char : " ";
    if (!this.running) this.step();
  }

  step() {
    const remaining = stepsRemaining(this.current, this.target);
    if (remaining <= 0) {
      this.running = false;
      return;
    }
    this.running = true;
    // far away: fast, the closer the target, the slower
    const duration = remaining > 4 ? 80 : 1000 - remaining * 200;
    this.el.style.setProperty("--flap-duration", duration + "ms");
    this.flapA.classList.add("animated");
    this.flapB.classList.add("animated");
    setTimeout(
      () => {
        this.current = nextChar(this.current);
        requestAnimationFrame(() => {
          this.flapA.classList.remove("animated");
          this.flapB.classList.remove("animated");
          this.render();
          requestAnimationFrame(() => this.step());
        });
      },
      duration + Math.random() * 50,
    );
  }
}

class SplitFlapDisplay extends HTMLElement {
  static observedAttributes = ["text"];

  connectedCallback() {
    if (this.flaps) return;
    const width = parseInt(this.getAttribute("width") ?? "13", 10);
    this.textContent = ""; // remove the fallback content shown without JavaScript
    this.flaps = Array.from({ length: width }, () => new SplitFlap(this));
    this.update();
  }

  attributeChangedCallback() {
    this.update();
  }

  update() {
    if (!this.flaps) return;
    const text = (this.getAttribute("text") ?? "").toLocaleUpperCase("de");
    this.flaps.forEach((flap, i) => flap.setTarget(text.charAt(i) || " "));
  }
}

customElements.define("split-flap-display", SplitFlapDisplay);
