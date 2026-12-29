import { StrictMode } from 'react';
import { createRoot } from 'react-dom/client';
import { App } from './App.tsx';
import './theme/tokens.css';
import './styles.css';
import { takeOverLaunchAtLogin } from './services/launchAtLogin.ts';
import { createAppState, removeScheduleColors, startApp } from './views/shell/bootstrap.ts';
import { removeChannelStorage } from './state/channelStorageRemoval.ts';
import { removePointGuardStorage } from './state/pointGuardStorageRemoval.ts';
import { removeSshMachineStorage } from './state/sshMachineStorageRemoval.ts';
import { browserStorage } from './state/storage.ts';

removeScheduleColors(localStorage);
removeChannelStorage(browserStorage());
removePointGuardStorage(browserStorage());
removeSshMachineStorage(browserStorage());
void takeOverLaunchAtLogin(browserStorage());
const app = createAppState();
startApp(app);

const root = document.getElementById('root');
if (!root) {
  throw new Error('PurePoint: #root element missing from index.html');
}

createRoot(root).render(
  <StrictMode>
    <App app={app} />
  </StrictMode>,
);
