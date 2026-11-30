import { createSignal, onMount, type Component } from "solid-js";
import { detectLang, dict, type Lang } from "./i18n";

type TermSeg = { t: string; d: number; cls?: string };

const TERM: Record<Lang, TermSeg[]> = {
  zh: [
    { t: "$ ", d: 420 },
    { t: "crossh open ~/Code/draw-backend", d: 46 },
    { t: "\n", d: 200 },
    { t: "✓ workspace: 2 projects, 3 tabs, 5 panes (daemon v2)", d: 0, cls: "ok" },
    { t: "\n$ ", d: 500 },
    { t: "crossh ls", d: 60 },
    { t: "\n", d: 220 },
    { t: "ID  ROLE   ALIVE  PROGRAM  PROJECT        TAB  PANE  CWD", d: 0, cls: "dim" },
    { t: "\n3   pane   yes    zsh      draw-backend   1    0     ~/Code/draw-backend", d: 0 },
    { t: "\n4   pane   yes    nvim     draw-backend   1    1     ~/Code/draw-backend", d: 0 },
    { t: "\n", d: 420 },
  ],
  en: [
    { t: "$ ", d: 420 },
    { t: "crossh open ~/Code/draw-backend", d: 46 },
    { t: "\n", d: 200 },
    { t: "✓ workspace: 2 projects, 3 tabs, 5 panes (daemon v2)", d: 0, cls: "ok" },
    { t: "\n$ ", d: 500 },
    { t: "crossh ls", d: 60 },
    { t: "\n", d: 220 },
    { t: "ID  ROLE   ALIVE  PROGRAM  PROJECT        TAB  PANE  CWD", d: 0, cls: "dim" },
    { t: "\n3   pane   yes    zsh      draw-backend   1    0     ~/Code/draw-backend", d: 0 },
    { t: "\n4   pane   yes    nvim     draw-backend   1    1     ~/Code/draw-backend", d: 0 },
    { t: "\n", d: 420 },
  ],
};

const App: Component = () => {
  const [lang, setLang] = createSignal<Lang>(detectLang());
  const [ver, setVer] = createSignal("v0.50.0");
  const [termHtml, setTermHtml] = createSignal<TermSeg[]>([]);
  const t = (k: string) => dict[lang()][k] ?? k;

  const switchLang = (l: Lang) => {
    setLang(l);
    document.documentElement.setAttribute("lang", l === "zh" ? "zh-CN" : "en");
    document.title = l === "zh" ? "crossh — 本地优先终端工作环境" : "crossh — Local-first terminal workspace";
    try {
      localStorage.setItem("crossh-lang", l);
    } catch {}
  };

  onMount(() => {
    document.documentElement.setAttribute("lang", lang() === "zh" ? "zh-CN" : "en");
    const reduced = window.matchMedia("(prefers-reduced-motion: reduce)").matches;
    const seq = () => TERM[lang()];
    if (reduced) {
      setTermHtml(seq());
    } else {
      let si = 0;
      let ci = 0;
      let cur: TermSeg[] = [];
      let timer = 0;
      const step = () => {
        const s = seq()[si];
        if (!s) {
          window.clearTimeout(timer);
          return;
        }
        if (ci <= s.t.length) {
          const done = seq().slice(0, si);
          const part: TermSeg = { t: s.t.slice(0, ci), d: 0, cls: s.cls };
          setTermHtml([...done, part]);
          ci++;
          timer = window.setTimeout(step, s.d || 40);
          if (ci > s.t.length) {
            si++;
            ci = 0;
          }
        } else {
          si++;
          ci = 0;
          timer = window.setTimeout(step, 60);
        }
        void cur;
      };
      step();
    }

    const io = new IntersectionObserver(
      (es) => es.forEach((e) => e.isIntersecting && e.target.classList.add("in")),
      { threshold: 0.12 },
    );
    document.querySelectorAll(".reveal").forEach((el) => io.observe(el));

    fetch("https://api.github.com/repos/xcrong/crossh/releases/latest")
      .then((r) => (r.ok ? r.json() : null))
      .then((j) => {
        const tag = String(j?.tag_name || "").replace(/^v/, "");
        if (tag) setVer("v" + tag);
      })
      .catch(() => {});
  });

  return (
    <>
      <header class="top">
        <div class="wrap nav">
          <a class="brand" href="#top">
            <img src="/favicon.svg" alt="crossh logo" />
            <span>crossh</span>
            <small>{ver()}</small>
          </a>
          <nav class="links" aria-label="primary">
            <a class="hide-m" href="#features">{t("nav.features")}</a>
            <a class="hide-m" href="#start">{t("nav.start")}</a>
            <a class="hide-m" href="#keys">{t("nav.keys")}</a>
            <a class="cta" href="#download">{t("nav.download")}</a>
            <a href="https://github.com/xcrong/crossh" rel="noopener">GitHub</a>
            <div class="lang" role="group" aria-label="language">
              <button type="button" aria-pressed={lang() === "zh"} onClick={() => switchLang("zh")}>中文</button>
              <button type="button" aria-pressed={lang() === "en"} onClick={() => switchLang("en")}>EN</button>
            </div>
          </nav>
        </div>
      </header>

      <main id="top" class="wrap">
        <div class="hero">
          <div>
            <div class="eyebrow">{t("hero.eyebrow")}</div>
            <h1>{t("hero.h1")}</h1>
            <p class="lede">{t("hero.lede")}</p>
            <div class="cta-row">
              <a class="btn primary" href="https://github.com/xcrong/crossh/releases/latest" rel="noopener">
                <span>{t("hero.dl")}</span> →
              </a>
              <a class="btn ghost" href="https://github.com/xcrong/crossh" rel="noopener">GitHub</a>
            </div>
            <div class="meta">
              <span><strong>●</strong> {t("hero.m1")}</span>
              <span>{t("hero.m2")}</span>
              <span>GPL-3.0-or-later</span>
            </div>
          </div>
          <div class="term" aria-label="terminal demo">
            <div class="term-bar">
              <span class="dot r" /><span class="dot y" /><span class="dot g" />
              <span class="term-title">crossh — zsh</span>
              <span class="detach">{t("term.detach")}</span>
            </div>
            <div class="term-body" aria-live="polite">
              {termHtml().map((s) => (
                <span class={`line ${s.cls ?? ""}`}>
                  {s.t.startsWith("$") ? (
                    <>
                      <span class="prompt">$ </span>
                      {s.t.slice(2)}
                    </>
                  ) : (
                    s.t
                  )}
                </span>
              ))}
              <span class="caret" />
              <div class="line dim">{t("term.comment")}</div>
            </div>
            <div class="term-foot">
              <span>daemon/workspace.json</span><span>·</span><span>{t("term.foot")}</span>
            </div>
          </div>
        </div>

        <section id="features">
          <div class="sec-head"><h2>{t("f.h")}</h2><p>{t("f.sub")}</p></div>
          <div class="grid">
            <div class="card reveal"><h3><i>▦</i><span>{t("f1.h")}</span></h3><p>{t("f1.p")}</p></div>
            <div class="card reveal"><h3><i>⑂</i><span>{t("f2.h")}</span></h3><p>{t("f2.p")}</p></div>
            <div class="card reveal"><h3><i>✎</i><span>{t("f3.h")}</span></h3><p>{t("f3.p")}</p></div>
            <div class="card reveal"><h3><i>◔</i><span>{t("f4.h")}</span></h3><p>{t("f4.p")}</p></div>
            <div class="card reveal"><h3><i>⬈</i><span>{t("f5.h")}</span></h3><p>{t("f5.p")}</p></div>
            <div class="card reveal"><h3><i>⬣</i><span>{t("f6.h")}</span></h3><p>{t("f6.p")}</p></div>
          </div>
        </section>

        <section id="start">
          <div class="sec-head"><h2>{t("s.h")}</h2><p>{t("s.sub")}</p></div>
          <div class="cols">
            <pre class="reveal"><span class="c"># Xcode CLT + Rust (edition 2024)</span>{"\ncargo run            "}<span class="c"># dev</span>{"\ncargo run --release  "}<span class="c"># release</span>{"\n\n"}<span class="c"># Git Viewer</span>{"\ncrossh git ~/Code/draw-backend"}</pre>
            <pre class="reveal"><span class="c"># open in daemon, then wake GUI</span>{"\ncrossh open ~/Code/draw-backend\ncrossh open git      "}<span class="c"># no escape needed</span>{"\n\n"}<span class="c"># sessions</span>{"\ncrossh ls\ncrossh run -- make test\ncrossh capture <id>\ncrossh daemon status"}</pre>
          </div>
        </section>

        <section id="keys">
          <div class="sec-head"><h2>{t("k.h")}</h2><p>{t("k.sub")}</p></div>
          <table class="reveal">
            <thead><tr><th>{t("k.c1")}</th><th>{t("k.c2")}</th></tr></thead>
            <tbody>
              <tr><td><kbd>Cmd/Ctrl + T</kbd></td><td>{t("k1")}</td></tr>
              <tr><td><kbd>Cmd/Ctrl + W</kbd></td><td>{t("k2")}</td></tr>
              <tr><td><kbd>Cmd/Ctrl + Tab</kbd> / <kbd>Shift + Tab</kbd></td><td>{t("k3")}</td></tr>
              <tr><td><kbd>Cmd/Ctrl + 1..9</kbd></td><td>{t("k4")}</td></tr>
              <tr><td><kbd>sidebar search + Enter</kbd></td><td>{t("k5")}</td></tr>
            </tbody>
          </table>
        </section>

        <section id="download">
          <div class="sec-head">
            <h2>{t("d.h")}</h2>
            <p><span>{t("d.sub")}</span> · <a href="https://github.com/xcrong/crossh/releases/latest" rel="noopener">releases/latest</a></p>
          </div>
          <div class="dl">
            <div class="card reveal">
              <h3><i>◆</i>macOS</h3>
              <div class="ver">crossh-*-aarch64/x86_64-macos.zip<br />crossh.app（unsigned）</div>
              <p>{t("d.mac")}</p>
              <a href="https://github.com/xcrong/crossh/releases/latest" rel="noopener">{t("d.go")}</a>
            </div>
            <div class="card reveal">
              <h3><i>⬢</i>Linux</h3>
              <div class="ver">.tar.gz · .AppImage · .deb · .rpm<br />x86_64 / aarch64</div>
              <p>{t("d.lin")}</p>
              <a href="https://github.com/xcrong/crossh/releases/latest" rel="noopener">{t("d.go")}</a>
            </div>
            <div class="card reveal">
              <h3><i>▣</i>Windows</h3>
              <div class="ver">*-windows-x86_64.zip<br />*-setup.exe（per-user）</div>
              <p>{t("d.win")}</p>
              <a href="https://github.com/xcrong/crossh/releases/latest" rel="noopener">{t("d.go")}</a>
            </div>
          </div>
          <div class="note">{t("d.note")}</div>
        </section>

        <section id="road">
          <div class="sec-head"><h2>{t("r.h")}</h2><p>{t("r.sub")}</p></div>
          <div class="cols">
            <div class="card reveal"><h3><i>✓</i><span>{t("r1.h")}</span></h3><p>{t("r1.p")}</p></div>
            <div class="card reveal"><h3><i>○</i><span>{t("r2.h")}</span></h3><p>{t("r2.p")}</p></div>
          </div>
        </section>
      </main>

      <footer>
        <div class="wrap">
          <span>crossh · GPL-3.0-or-later · {t("ft.t")}</span>
          <span>© {new Date().getFullYear()} xcrong · <a href="https://github.com/xcrong/crossh" rel="noopener">GitHub</a></span>
        </div>
      </footer>
    </>
  );
};

export default App;
