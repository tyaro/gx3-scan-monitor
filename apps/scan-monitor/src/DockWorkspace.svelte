<script>
  import { MediaQuery } from 'svelte/reactivity';
  import { untrack } from 'svelte';
  import { DockHost, createDockState } from '@banto/dock-svelte';

  let { project, circuit, monitor, input, history, properties, devices, titles = {} } = $props();
  const compact = new MediaQuery('(max-width: 850px)');
  const layoutVersion = 4;
  const panes = untrack(() => Object.entries({
    project: 'プロジェクト', circuit: '回路', monitor: 'モニタ', input: '入力', history: '履歴',
    ...(properties ? { properties: 'プロパティ' } : {}),
    ...(devices ? { devices: 'デバイスモニタ' } : {}), ...titles
  }).map(([id, title]) => ({ type: 'panel', id, title })));
  const [navigation, document, values, commands, timeline] = panes;
  const inspector = panes.find(pane => pane.id === 'properties');
  const devicePanel = panes.find(pane => pane.id === 'devices');

  const desktopChildren = inspector ? [
    navigation,
    { type: 'split', id: 'editor-and-tools', direction: 'column', sizes: [0.80, 0.20], children: [
      document,
      { type: 'tabs', id: 'editor-tools', children: [values, commands, timeline, ...(devicePanel ? [devicePanel] : [])], activeIndex: 0 }
    ] },
    inspector
  ] : [
    navigation, devicePanel ? { type:'tabs', id:'station-documents', children:[document, devicePanel], activeIndex:0 } : document,
    { type: 'split', id: 'instrument-stack', direction: 'column', sizes: [0.38, 0.35, 0.27],
      children: [values, timeline, commands] }
  ];

  const desktop = createDockState({
    version: layoutVersion,
    floating: [],
    docked: {
      type: 'split', id: 'workspace-columns', direction: 'row',
      sizes: inspector ? [0.17, 0.68, 0.15] : [0.18, 0.55, 0.27],
      children: desktopChildren
    }
  });

  const mobile = createDockState({
    version: layoutVersion, floating: [],
    docked: { type: 'tabs', id: 'workspace-tabs', children: panes, activeIndex: 1 }
  });
  let host = $state();
  const singleStation = Boolean(inspector);

  export function showPane(id) {
    host?.showPanel(id);
  }
</script>

<div class="dock-workspace" class:embedded-document={singleStation && !compact.current}>
  {#key compact.current}
    <DockHost bind:this={host} dock={compact.current ? mobile : desktop}
      capabilities={id => singleStation && id === 'circuit'
        ? { close: false, move: false, undock: false, collapse: false, autoHide: false }
        : { close: false }}
      persistent={id => singleStation && id === 'circuit'} keepMounted={() => true}>
      {#snippet panel(content)}
        <div data-panel={content.id} class:fill-dock={content.id === 'devices' || singleStation && content.id === 'circuit'}>
          {#if content.id === 'project'}{@render project(() => host?.showPanel('circuit'), () => compact.current && host?.showPanel('monitor'))}
          {:else if content.id === 'circuit'}{@render circuit(() => compact.current && host?.showPanel('monitor'))}
          {:else if content.id === 'monitor'}
            {@render monitor(() => host?.showPanel('circuit'),
              (compact.current ? mobile : desktop).panels.some(pane => pane.id === 'monitor' && pane.onScreen))}
          {:else if content.id === 'devices'}
            {@render devices?.((compact.current ? mobile : desktop).panels.some(pane => pane.id === 'devices' && pane.onScreen))}
          {:else if content.id === 'history'}{@render history()}
          {:else if content.id === 'input'}{@render input()}
          {:else if content.id === 'properties'}{@render properties?.()}
          {/if}
        </div>
      {/snippet}
    </DockHost>
  {/key}
</div>

<style>
  .dock-workspace {
    min-width: 0;
    height: max(30rem, calc(100dvh - 9rem));
    flex: 1 1 auto;
  }

  .dock-workspace :global(.tab-strip) {
    overflow-x: auto;
  }

  .embedded-document :global([data-dock-drop-id="circuit"] > .titlebar) {
    display: none;
  }

  .fill-dock {
    height: 100%;
    min-height: 0;
  }
</style>
