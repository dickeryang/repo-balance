<script setup lang="ts">
import { onMounted, ref } from 'vue'
import { ElMessage, ElMessageBox } from 'element-plus'
import { useI18n } from '../../i18n'
import * as ipc from '../../ipc/commands'
import type { PluginInfo } from '../../types/models'

const { t } = useI18n()

/** 插件目录内的全部条目（加载失败的文件也保留，并在行内显示原因）。 */
const plugins = ref<PluginInfo[]>([])
const loading = ref(false)
/** 进行中的操作：'import' 或正在移除的文件名；用于禁用按钮防重复提交。 */
const busy = ref<string | null>(null)

async function refresh() {
  loading.value = true
  try {
    plugins.value = await ipc.listPlugins()
  } catch (e) {
    ElMessage.error(`${t('plugins.loadFailed')}: ${String(e)}`)
  } finally {
    loading.value = false
  }
}

async function importPlugin() {
  if (busy.value !== null) return
  busy.value = 'import'
  try {
    const info = await ipc.importPlugin()
    if (info === null) return // 用户取消
    ElMessage.success(t('plugins.imported').replace('{name}', info.name))
    await refresh()
  } catch (e) {
    ElMessage.error(`${t('plugins.importFailed')}: ${String(e)}`)
  } finally {
    busy.value = null
  }
}

async function togglePlugin(plugin: PluginInfo, enabled: boolean) {
  if (busy.value !== null) return
  const key = `toggle:${plugin.fileName}`
  busy.value = key
  try {
    await ipc.setPluginEnabled(plugin.fileName, enabled)
    plugin.enabled = enabled
    ElMessage.success(
      (enabled ? t('plugins.enabledMsg') : t('plugins.disabledMsg')).replace(
        '{name}',
        plugin.name,
      ),
    )
  } catch (e) {
    ElMessage.error(`${t('plugins.toggleFailed')}: ${String(e)}`)
  } finally {
    busy.value = null
  }
}

async function removePlugin(plugin: PluginInfo) {
  if (busy.value !== null) return
  try {
    await ElMessageBox.confirm(
      t('plugins.removeConfirm').replace('{name}', plugin.name),
      t('plugins.removeTitle'),
      {
        type: 'warning',
        confirmButtonText: t('plugins.remove'),
        cancelButtonText: t('plugins.cancel'),
      },
    )
  } catch {
    return // 用户取消
  }
  if (busy.value !== null) return
  busy.value = plugin.fileName
  try {
    await ipc.removePlugin(plugin.fileName)
    ElMessage.success(t('plugins.removed').replace('{name}', plugin.name))
    await refresh()
  } catch (e) {
    ElMessage.error(`${t('plugins.removeFailed')}: ${String(e)}`)
  } finally {
    busy.value = null
  }
}

/** 维度显示沿用报告页的 filter.* 文案。 */
function categoryLabel(category: string): string {
  const key = `filter.${category}`
  const value = t(key)
  return value === key ? category : value
}

function fmtBytes(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`
  if (bytes < 1_048_576) return `${(bytes / 1024).toFixed(1)} KiB`
  return `${(bytes / 1_048_576).toFixed(1)} MiB`
}

onMounted(refresh)
</script>

<template>
  <div class="card">
    <div class="head">
      <h2>{{ t('plugins.title') }}</h2>
      <span class="badge" :class="{ muted: plugins.length === 0 }">
        {{ t('plugins.count').replace('{n}', String(plugins.length)) }}
      </span>
    </div>
    <p class="dim desc">{{ t('plugins.desc') }}</p>

    <div class="actions">
      <el-button
        size="small"
        :loading="busy === 'import'"
        :disabled="busy !== null"
        @click="importPlugin"
      >
        {{ t('plugins.import') }}
      </el-button>
      <el-button size="small" plain :loading="loading" :disabled="busy !== null" @click="refresh">
        {{ t('plugins.refresh') }}
      </el-button>
    </div>

    <p v-if="!loading && plugins.length === 0" class="dim empty">{{ t('plugins.empty') }}</p>

    <div v-for="plugin in plugins" :key="plugin.fileName" class="plugin-row">
      <div class="plugin-head">
        <strong>{{ plugin.name }}</strong>
        <code>{{ plugin.id }}</code>
        <span v-if="plugin.version" class="dim">v{{ plugin.version }}</span>
        <span v-if="plugin.error" class="badge error">{{ t('plugins.error') }}</span>
        <span class="badge" :class="{ muted: !plugin.enabled }">
          {{ plugin.enabled ? t('plugins.enabled') : t('plugins.disabled') }}
        </span>
        <el-button
          class="remove"
          size="small"
          text
          :loading="busy === plugin.fileName"
          :disabled="busy !== null"
          @click="removePlugin(plugin)"
        >
          {{ t('plugins.remove') }}
        </el-button>
        <el-switch
          :model-value="plugin.enabled"
          :loading="busy === `toggle:${plugin.fileName}`"
          :disabled="busy !== null"
          :title="t('plugins.toggle')"
          :aria-label="t('plugins.toggle')"
          @change="(value) => togglePlugin(plugin, Boolean(value))"
        />
      </div>
      <p v-if="plugin.description" class="dim desc">{{ plugin.description }}</p>
      <p v-else-if="!plugin.error" class="dim desc">{{ t('plugins.noDescription') }}</p>
      <div v-if="plugin.categories.length > 0" class="categories">
        <span class="dim">{{ t('plugins.categories') }}:</span>
        <span v-for="category in plugin.categories" :key="category" class="chip">
          {{ categoryLabel(category) }}
        </span>
      </div>
      <p v-if="plugin.error" class="error-text">{{ plugin.error }}</p>
      <p v-if="plugin.error && plugin.enabled" class="dim desc">
        {{ t('plugins.unavailable') }}
      </p>
      <p v-if="!plugin.enabled" class="dim desc">{{ t('plugins.disabledHint') }}</p>
      <p class="dim meta">
        {{ t('plugins.file') }}: {{ plugin.fileName }} · {{ fmtBytes(plugin.bytes) }}
      </p>
    </div>

    <p class="dim hint">{{ t('plugins.hint') }}</p>
  </div>
</template>

<style scoped>
.head {
  display: flex;
  align-items: center;
  gap: 10px;
}
.desc {
  margin-top: 10px;
  font-size: 12px;
  line-height: 1.7;
}
.actions {
  display: flex;
  gap: 8px;
  margin-top: 12px;
}
.badge {
  display: inline-block;
  padding: 3px 10px;
  border-radius: 999px;
  font-size: 11px;
  font-weight: 600;
  color: var(--ok);
  background: rgba(79, 240, 122, 0.12);
}
.badge.muted {
  color: var(--text-dim);
  background: var(--bg-card);
  border: 1px solid var(--border);
}
.badge.error {
  color: var(--critical);
  background: var(--critical-soft);
}
.empty {
  margin-top: 14px;
}
.plugin-row {
  margin-top: 14px;
  padding: 12px 14px;
  border: 1px solid var(--border);
  border-radius: 8px;
  background: var(--bg-card);
}
.plugin-head {
  display: flex;
  align-items: center;
  gap: 10px;
  flex-wrap: wrap;
  font-size: 13px;
}
.plugin-head code {
  font-family: "SF Mono", Menlo, monospace;
  font-size: 11px;
  color: var(--text-dim);
}
.remove {
  margin-left: auto;
}
.categories {
  display: flex;
  align-items: center;
  gap: 6px;
  margin-top: 8px;
  flex-wrap: wrap;
  font-size: 11px;
}
.chip {
  padding: 2px 8px;
  border-radius: 999px;
  border: 1px solid var(--border);
  font-size: 11px;
}
.error-text {
  margin-top: 8px;
  font-size: 11px;
  line-height: 1.6;
  color: var(--critical);
  word-break: break-word;
}
.meta {
  margin-top: 8px;
  font-size: 11px;
}
.hint {
  margin-top: 14px;
  font-size: 11px;
  line-height: 1.7;
}
</style>
