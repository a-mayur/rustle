<script>
  import Icon from './Icon.svelte';
  import { duration, eta, fileType, percent, size, speed } from './lib/format.js';

  let { jobs, empty, selectedId, ontoggle, onadd } = $props();

  function status(job) {
    const total = job.total == null ? 'unknown size' : size(job.total);
    const part = `${size(job.downloaded)} of ${total}`;
    if (job.status === 'done') return total;
    if (job.status === 'paused') return `Paused · ${part}`;
    if (job.status === 'failed') return `Failed · ${job.error}`;
    const left = Number.isFinite(eta(job)) ? ` · ${duration(eta(job))} left` : '';
    return `${part} · ${speed(job.speed)}${left}`;
  }
</script>

{#if empty}
  <div class="empty">
    <p>No downloads yet.</p>
    <button class="primary" onclick={onadd}><Icon name="plus" /> Add URL</button>
  </div>
{:else if jobs.length === 0}
  <p class="empty">No downloads match this filter.</p>
{:else}
  <ul class="list">
    {#each jobs as job (job.id)}
      <li class={[job.status, job.id === selectedId && "selected"]}>
        <span class="badge" aria-hidden="true">{fileType(job.file_name)}</span>
        <div class="body">
          <a href="#{job.id}" class="name" title={job.file_name}>{job.file_name}</a>
          <progress max="100" value={percent(job) ?? (job.status === 'running' ? null : 0)} aria-label="Progress of {job.file_name}"></progress>
          <span class="meta">{status(job)}</span>
        </div>
        {#if job.status === 'done'}
          <span class="pct">Done</span>
        {:else}
          <span class="pct">{percent(job) === null ? '' : `${Math.floor(percent(job))}%`}</span>
          <button
            class="icon"
            aria-label="{job.status === 'running' ? 'Pause' : 'Resume'} {job.file_name}"
            onclick={() => ontoggle(job)}
          >
            <Icon name={job.status === 'running' ? 'pause' : 'play'} />
          </button>
        {/if}
      </li>
    {/each}
  </ul>
{/if}
