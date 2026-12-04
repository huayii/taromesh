import { createRoot } from 'react-dom/client'
import App from './App'
import './index.css'

const container = document.getElementById('root')
if (!container) throw new Error('#root 容器不存在')

// 刻意不使用 StrictMode：与 Vue 版一致，挂载时只发起一次首轮轮询。
createRoot(container).render(<App />)
