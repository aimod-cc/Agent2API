import * as React from 'react'
import { createRoot } from 'react-dom/client'
import './float-island/styles.css'
import { FloatIslandApp } from './float-island/app'

const root = document.getElementById('float-island-root')
if (root) {
  createRoot(root).render(<FloatIslandApp />)
}
