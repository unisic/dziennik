<script>
  import { blocks } from './markdown.js';

  /** A blog post's Markdown (`markdown.js`), drawn element by element: none of its text reaches the page as HTML. */
  let { text } = $props();
  const tree = $derived(blocks(text ?? ''));
</script>

{#snippet line(list)}{#each list as s, i (i)}{#if s.type === 'text'}{s.text}{:else if s.type === 'br'}<br />{:else if s.type === 'code'}<code
      >{s.text}</code
    >{:else if s.type === 'b'}<strong>{@render line(s.spans)}</strong>{:else if s.type === 'i'}<em>{@render line(s.spans)}</em
    >{:else if s.href.startsWith('#')}<a href={s.href}>{@render line(s.spans)}</a>{:else}<a href={s.href} target="_blank" rel="noopener noreferrer"
      >{@render line(s.spans)}</a
    >{/if}{/each}{/snippet}

{#snippet all(list)}
  {#each list as b, i (i)}
    {#if b.type === 'h'}
      <svelte:element this={`h${b.level + 2}`}>{@render line(b.spans)}</svelte:element>
    {:else if b.type === 'p'}
      <p>{@render line(b.spans)}</p>
    {:else if b.type === 'ul'}
      <ul>
        {#each b.items as item, j (j)}<li>{@render line(item)}</li>{/each}
      </ul>
    {:else if b.type === 'ol'}
      <ol start={b.start}>
        {#each b.items as item, j (j)}<li>{@render line(item)}</li>{/each}
      </ol>
    {:else if b.type === 'quote'}
      <blockquote>{@render all(b.blocks)}</blockquote>
    {:else if b.type === 'code'}
      <pre><code>{b.text}</code></pre>
    {:else}
      <hr />
    {/if}
  {/each}
{/snippet}

<div class="markdown">{@render all(tree)}</div>
