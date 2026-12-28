<script setup lang="ts">
import { computed, onBeforeUnmount, ref } from 'vue';
import { useData } from 'vitepress';

const { frontmatter: home, lang } = useData();
const zh = computed(() => lang.value.startsWith('zh'));
const feedback = ref('');
let reset: ReturnType<typeof setTimeout>;

async function copyCommand() {
  try {
    await navigator.clipboard.writeText('cargo add lspf');
    feedback.value = zh.value ? '已复制' : 'Copied';
  } catch {
    feedback.value = zh.value ? '请手动复制命令' : 'Select the command to copy it';
  }
  clearTimeout(reset);
  reset = setTimeout(() => { feedback.value = ''; }, 2000);
}
onBeforeUnmount(() => clearTimeout(reset));
</script>

<template>
  <main class="intro">
    <section class="hero">
      <div>
        <p class="eyebrow">
          <svg width="22" height="22" viewBox="0 0 16 16" aria-hidden="true" shape-rendering="crispEdges">
            <path fill="currentColor" d="M7 15V9H3V8H2V7H1V4h4v1h2v2h1V5h1V3h2V2h5v4h-1v1h-1v1h-2v1H9v6z" />
            <path fill="#a6d944" d="M2 5h3v1h1v1H4V6H2zm8-1h2V3h3v1h-2v1h-2v1h-1z" />
          </svg>
          {{ zh ? 'Rust 语言工具框架' : 'Rust framework' }} <span>/</span> LSP 3.18
        </p>
        <h1>{{ home.headline }}<br>{{ zh ? '' : 'for ' }}<em>{{ home.accent }}</em><span class="period" /></h1>
        <p class="summary">{{ home.intro }}</p>
        <div class="actions">
          <a class="start" href="./getting-started">{{ home.start }} <span class="vpi-arrow-right" aria-hidden="true" /></a>
          <div class="install">
            <span aria-hidden="true">$</span><code>cargo add lspf</code>
            <button :aria-label="zh ? '复制安装命令' : 'Copy install command'" @click="copyCommand">
              <svg width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" aria-hidden="true">
                <rect x="8" y="8" width="13" height="13" rx="2" />
                <path d="M15 5a2 2 0 0 0-2-2H5a2 2 0 0 0-2 2v8a2 2 0 0 0 2 2" />
              </svg>
            </button>
            <span role="status">{{ feedback }}</span>
          </div>
        </div>
      </div>
      <img src="/island.webp" width="1280" height="853" alt="" fetchpriority="high" />
    </section>

    <h2>{{ home.pathsTitle }}</h2>
    <div class="paths">
      <a v-for="path in home.paths" :key="path.link" :href="`./${path.link}`">
        <span class="vpi-arrow-right" aria-hidden="true" />
        <svg viewBox="0 0 24 24" width="48" height="48" aria-hidden="true" shape-rendering="crispEdges" fill="#232e29">
          <g v-if="path.link === 'tutorials/server'">
            <path d="M1 6h1V5h2V4h2V3h15v1h1v1h1v14h-2v1h-2v1H2v-1H1z" />
            <path fill="#e3e6cf" d="M2 8h16v5H2zm0 7h16v5H2z" />
            <path fill="#fffce7" d="M3 7V6h2V5h2V4h13v1h-1v1h-1v1zM2 8h16v1H2zm0 7h16v1H2z" />
            <path fill="#939f92" d="M19 8h1V7h2v5h-2v1h-1zm0 7h1v-1h2v4h-2v1h-1zM2 12h16v1H2zm0 7h16v1H2z" />
            <path d="M4 9h1v2H4zm2 0h1v2H6zm2 0h1v2H8zm3 0h6v3h-6zM4 16h1v2H4zm2 0h1v2H6zm2 0h1v2H8zm3 0h6v3h-6z" />
            <path fill="#96e637" d="M12 10h2v1h-2zm0 7h2v1h-2z" /><path fill="#ff973c" d="M15 10h1v1h-1zm0 7h1v1h-1z" />
          </g>
          <g v-else-if="path.link === 'tutorials/client'">
            <path d="M3 3h16v1h2v1h1v13h-2v1h-1v1h1v2H1v-3h1v-1h2v-1H3z" />
            <path fill="#fff4d3" d="M4 4h14v13H4zM3 19h14v1h1v1H2v-1h1z" />
            <path fill="#bbab91" d="M19 5h1v1h1v11h-2zM4 16h14v1H4zm0 3h11v1H4z" />
            <path d="M5 5h12v9H5zm9 10h2v1h-2z" /><path fill="#195640" d="M6 6h10v7H6z" />
            <path fill="#c2f97b" d="M7 7h1v1h1v1h1v1H9v1H8v1H7v-2h1V9H7zm4 4h4v1h-4z" />
          </g>
          <g v-else>
            <path d="M1 5h1V4h7v1h2v1h10v1h1v3h2v3h-1v4h-1v3h-1v1H2v-1H1z" />
            <path fill="#f2af49" d="M2 5h7v1h1v1h11v2H5v1H4v4H3v4H2z" />
            <path fill="#fff9de" d="M6 8h13v2H6z" />
            <path fill="#ffda74" d="M5 11h18v2h-1v4h-1v2H3v-1h1v-4h1z" />
            <path fill="#fff4ac" d="M5 11h18v1H5z" /><path fill="#da8132" d="M3 19h18v1H3z" />
          </g>
        </svg>
        <h3>{{ path.title }}</h3>
        <p>{{ path.detail }}</p>
      </a>
    </div>
  </main>
</template>

<style scoped>
.hero {
  position: relative;
  isolation: isolate;
  display: grid;
  grid-template-columns: 51% 49%;
  align-items: center;
  padding: clamp(3.5rem, 6vw, 5.5rem) 0;
}
.hero::before {
  content: '';
  position: absolute;
  z-index: -1;
  inset: 0 -15% 0 32%;
  background: radial-gradient(var(--vp-c-divider) 1px, transparent 1.1px) center / 18px 18px;
  mask-image: radial-gradient(ellipse closest-side, black 55%, transparent);
}
.hero img { width: 108%; max-width: none; height: auto; margin-left: -4%; }
.eyebrow {
  display: flex;
  align-items: center;
  gap: 12px;
  font: 600 13px/1.5 var(--vp-font-family-mono);
  letter-spacing: .08em;
  text-transform: uppercase;
  color: var(--vp-c-brand-1);
}
.eyebrow span { color: var(--vp-c-text-3); }
h1 { margin: 22px 0; font-size: min(5.35vw, 72px); line-height: 1.06; font-weight: 740; letter-spacing: -.047em; }
h1:lang(zh) { line-height: 1.15; letter-spacing: -.045em; }
em { font-style: normal; color: var(--vp-c-brand-1); }
.period { display: inline-block; width: .14em; height: .14em; margin-left: .065em; background: #90be2c; }
.summary { max-width: 29em; font-size: 18px; line-height: 1.65; color: var(--vp-c-text-2); text-wrap: pretty; }
.summary:lang(zh) { max-width: 27em; line-height: 1.85; }
.actions, .start, .install { display: flex; align-items: center; }
.actions { gap: 14px; margin-top: 32px; flex-wrap: wrap; }
.start, .install { height: 50px; border-radius: 9px; }
.start { padding: 0 22px; gap: 18px; font-size: 16px; font-weight: 600; color: var(--vp-c-bg); background: var(--vp-c-brand-1); }
.start:hover { background: var(--vp-c-brand-2); }
.start span { font-size: 20px; }
.install { position: relative; border: 1px solid var(--vp-c-border); background: var(--vp-c-bg-elv); padding-left: 16px; gap: 10px; font: 15px var(--vp-font-family-mono); }
.install > span:first-child { color: var(--vp-c-brand-1); }
.install code { user-select: all; }
.install button { display: grid; place-items: center; width: 44px; height: 100%; color: var(--vp-c-text-2); }
.install button:hover { color: var(--vp-c-brand-1); }
[role=status] { position: absolute; right: 0; top: 108%; color: var(--vp-c-brand-1); font-size: 13px; }
h2 { display: flex; align-items: center; gap: 22px; font-size: 25px; font-weight: 670; line-height: 1.4; letter-spacing: -.035em; }
h2::after { content: ''; height: 1px; flex: 1; background: var(--vp-c-divider); }
.paths { display: grid; grid-template-columns: repeat(3, 1fr); gap: 20px; margin-top: 24px; }
.paths a { padding: 24px 28px 28px; border-radius: 14px; background: var(--vp-c-bg-elv); border: 1px solid var(--vp-c-divider); box-shadow: 0 3px 0 var(--vp-c-bg-alt); }
.paths span { float: right; margin-top: 8px; color: var(--vp-c-text-3); font-size: 22px; }
.paths a:hover { border-color: var(--vp-c-brand-1); box-shadow: 0 3px 0 var(--vp-c-brand-soft); }
.paths a:hover :is(h3, span) { color: var(--vp-c-brand-1); }
h3 { margin: 16px 0 8px; font-size: 21px; font-weight: 650; letter-spacing: -.025em; }
.paths p { font-size: 15px; line-height: 1.68; color: var(--vp-c-text-2); text-wrap: balance; }
@media (max-width: 959px) {
  .hero { grid-template-columns: 1fr; gap: 38px; padding: 48px 0; text-align: center; }
  .hero::before { inset: 45% -12% 0; }
  .hero img { width: min(100%, 460px); margin: auto; }
  .eyebrow, .actions { justify-content: center; }
  h1 { font-size: min(10.4vw, 62px); }
  .summary { margin: auto; }
  .paths a { padding: 20px; }
}
@media (max-width: 759px) {
  .hero { padding: 32px 0 40px; }
  h1 { margin: 16px 0; }
  .summary { font-size: 16px; }
  .actions { gap: 10px; margin-top: 24px; }
  .start, .install { height: 46px; gap: 6px; padding-left: 12px; font-size: 13px; }
  .start { font-size: 14px; padding-right: 12px; }
  .install button { width: 36px; }
  .paths { grid-template-columns: 1fr; gap: 14px; margin-top: 18px; }
  .paths svg { float: left; width: 38px; height: 38px; margin-right: 14px; }
  h3 { line-height: 38px; margin: 0 0 8px; font-size: 19px; }
  h2 { font-size: 22px; }
}
@media (prefers-reduced-motion: no-preference) {
  .paths a, .start, .vpi-arrow-right { transition: .16s ease; transition-property: color, background-color, border-color, box-shadow, transform; }
  a:hover .vpi-arrow-right { transform: translateX(4px); }
}
</style>
