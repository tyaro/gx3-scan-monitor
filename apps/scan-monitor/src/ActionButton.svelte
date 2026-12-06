<script>
  import { Tooltip } from '@banto/ui';

  let { action, label, disabled = false, primary = false, onclick } = $props();
  const icons = {
    edit: 'M13.5 5.5l5 5M4 20l4.5-1 11-11a2 2 0 0 0-5-5l-11 11L4 20z',
    step: 'M5 5l11 7-11 7V5zM19 5v14',
    play: 'M6 4l13 8-13 8V4z',
    pause: 'M8 5v14M16 5v14',
    reset: 'M3 11a9 9 0 1 1 3 8M3 5v6h6',
    undo: 'M9 5l-6 6 6 6M3 11h11a5 5 0 0 1 0 10',
    redo: 'M15 5l6 6-6 6M21 11H10a5 5 0 0 0 0 10',
    save: 'M12 3v11m-4-4 4 4 4-4M4 15v5h16v-5',
    open: 'M3 18V5h6l3 3h8v3M3 18l4-7h15l-4 7H3z',
    view: 'M2 12s3.5-6 10-6 10 6 10 6-3.5 6-10 6S2 12 2 12zm13 0a3 3 0 1 1-6 0 3 3 0 0 1 6 0z',
    devices: 'M4 5h16v14H4zM4 10h16M4 14h16M10 10v9',
    live: 'M4 5l8 7-8 7V5zm8 0 8 7-8 7V5z',
    previous: 'M15 5l-7 7 7 7',
    next: 'M9 5l7 7-7 7'
  };
</script>

<Tooltip text={label} describe={false}>
  {#snippet children(trigger)}
    <button {...trigger} type="button" class="scan-icon-button" class:primary
      aria-label={label} {disabled} {onclick}>
      <svg aria-hidden="true" viewBox="0 0 24 24" width="17" height="17" fill="none"
        stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round">
        <path d={icons[action]}/>
      </svg>
    </button>
  {/snippet}
</Tooltip>
