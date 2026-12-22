<script>
  import Icon from './Icon.svelte';
  import { duration, eta, host, percent, size, speed } from './lib/format.js';

  let { job, segments, root, onclose, ontoggle, onremove } = $props();
  const STATUS = { running: 'Downloading', paused: 'Paused', failed: 'Failed', done: 'Done' };
  // Segment starts and ends are only positions on a map when the size is known.
  const mapped = $derived(job.total ? segments : []);
  // Percent, because browsers clamp SVG coordinates far below typical file sizes.
  const pct = (bytes) => (bytes / job.total) * 100;
  const active = $derived(segments.filter((s) => s.pos < s.end));
  const folder = $derived(job.folder.startsWith('/') ? job.folder : [root, job.folder].filter(Boolean).join('/'));
  // Browsers offer the clipboard only over HTTPS or on localhost.
  const canCopy = !!navigator.clipboard;
</script>

<aside class="detail" aria-label="Download details">
  <header>
    <h2>{job.file_name}</h2>
    <button class="icon" aria-label="Close details" onclick={onclose}><Icon name="x" /></button>
  </header>

  <p class="state {job.status}">
    {STATUS[job.status]}{percent(job) === null ? '' : ` · ${percent(job).toFixed(1)}%`}
  </p>
  {#if job.error}<p class="field-error">{job.error}</p>{/if}

  {#if mapped.length}
    <h3>File map</h3>
    <svg class="map" viewBox="0 0 100 1" preserveAspectRatio="none" role="img"
      aria-label="{active.length} parts of the file are downloading">
      {#each mapped as s (s.start)}
        <rect class="s{s.color} track" x={pct(s.start)} width={pct(s.end - s.start)} height="1" />
        <rect class="s{s.color}" x={pct(s.start)} width={pct(s.pos - s.start)} height="1" />
      {/each}
    </svg>
    <h3>Connections ({active.length})</h3>
    <ol class="conns">
      {#each active as s (s.start)}
        <li>
          <svg class="dot" viewBox="0 0 10 10" aria-hidden="true"><rect class="s{s.color}" width="10" height="10" rx="3" /></svg>
          <span>from {size(s.start)}</span>
          <span>{size(s.end - s.pos)} left</span>
          <b>{speed(s.speed)}</b>
        </li>
      {/each}
    </ol>
  {/if}

  <dl class="facts">
    <dt>Size</dt><dd>{job.total == null ? 'Unknown' : size(job.total)}</dd>
    {#if job.status !== 'done'}<dt>Downloaded</dt><dd>{size(job.downloaded)}</dd>{/if}
    {#if job.status === 'running'}
      <dt>Speed</dt><dd>{speed(job.speed)}</dd>
      <dt>Time left</dt><dd>{duration(eta(job))}</dd>
    {/if}
    <dt>Saved in</dt><dd>{folder}</dd>
    <dt>Server</dt><dd>{host(job.url)}</dd>
    <dt>Added</dt><dd>{new Date(job.created_at * 1000).toLocaleString()}</dd>
    <dt>URL</dt><dd class="url">{job.url}</dd>
  </dl>

  <footer>
    {#if job.status !== 'done'}
      <button class="primary" onclick={ontoggle}>
        <Icon name={job.status === 'running' ? 'pause' : 'play'} />
        {job.status === 'running' ? 'Pause' : 'Resume'}
      </button>
    {/if}
    {#if canCopy}<button onclick={() => navigator.clipboard.writeText(job.url)}>Copy URL</button>{/if}
    <button class="danger" onclick={onremove}><Icon name="trash" /> Delete</button>
  </footer>
</aside>
