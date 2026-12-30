import { defineConfig } from 'vite'
import react from '@vitejs/plugin-react'

// https://vite.dev/config/
export default defineConfig({
  plugins: [react()],
  server: {
    port: 1420,
    strictPort: true,
    // Rust 的編譯產物有幾十萬個檔案，worktree 裡又是捷徑：監看或掃描它會讓畫面空白好幾分鐘。
    watch: { ignored: ['**/src-tauri/**', `${import.meta.dirname}/.worktrees/**`] },
  },
  optimizeDeps: { entries: ['index.html'] },
  test: {
    environment: 'jsdom',
    setupFiles: ['src/test-setup.ts'],
    globals: true,
  },
} as Parameters<typeof defineConfig>[0])
