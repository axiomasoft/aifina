<script setup lang="ts">
import type {
  SavedTargetKind,
  SavedTargetRef,
  SavedTargetStatus,
} from './savedTargetResolver';

const props = defineProps<{
  readonly currentDocId: string;
  readonly isCurrentFavorite: boolean;
  readonly favorites: readonly SavedTargetRef[];
  readonly recents: readonly SavedTargetRef[];
  readonly status: SavedTargetStatus;
  readonly notice: string;
  readonly supportRef: string;
  readonly displayLabel: (ref: SavedTargetRef) => string;
  readonly onToggleFavorite: () => void;
  readonly onRemoveFavorite: (targetId: string) => void;
  readonly onOpenTarget: (ref: SavedTargetRef, via: SavedTargetKind) => void;
  readonly onBackToList: () => void;
  readonly onOpenHelp: () => void;
}>();
</script>

<template>
  <section
    v-if="props.currentDocId || props.favorites.length || props.recents.length || props.notice"
    class="af-saved-targets-bar"
    role="region"
    aria-label="Избранное и недавние цели"
    data-af-saved-targets
  >
    <div class="af-saved-targets-controls">
      <button
        v-if="props.currentDocId"
        type="button"
        data-af-favorite-toggle
        :aria-pressed="props.isCurrentFavorite"
        @click="props.onToggleFavorite"
      >
        {{ props.isCurrentFavorite ? 'Удалить из избранного' : 'В избранное' }}
      </button>
    </div>

    <div v-if="props.favorites.length" data-af-favorites-list>
      <span>Избранное:</span>
      <span
        v-for="item in props.favorites"
        :key="`fav-${item.targetId}`"
        class="af-saved-target-chip"
        :data-af-favorite-item="item.targetId"
      >
        <button
          type="button"
          :data-af-favorite-open="item.targetId"
          @click="props.onOpenTarget(item, 'favorite')"
        >
          {{ props.displayLabel(item) }}
        </button>
        <button
          type="button"
          :data-af-favorite-remove="item.targetId"
          :aria-label="`Удалить из избранного ${item.targetId}`"
          @click="props.onRemoveFavorite(item.targetId)"
        >
          ×
        </button>
      </span>
    </div>

    <div v-if="props.recents.length" data-af-recents-list>
      <span>Недавние:</span>
      <button
        v-for="item in props.recents"
        :key="`rec-${item.targetId}`"
        type="button"
        :data-af-recent-open="item.targetId"
        @click="props.onOpenTarget(item, 'recent')"
      >
        {{ props.displayLabel(item) }}
      </button>
    </div>

    <div
      v-if="props.notice"
      role="alert"
      data-af-saved-target-notice
      :data-af-saved-target-status="props.status"
    >
      <span>
        {{ props.notice }}
        <template v-if="props.supportRef"> · Код обращения: {{ props.supportRef }}</template>
      </span>
      <button
        v-if="props.status === 'denied' || props.status === 'error' || props.status === 'unconfigured'"
        type="button"
        data-af-saved-target-back
        @click="props.onBackToList"
      >
        К доступному списку
      </button>
      <button
        type="button"
        data-af-saved-target-help
        @click="props.onOpenHelp"
      >
        Локальная помощь
      </button>
    </div>
  </section>
</template>
