import { fixture } from './peer';
const peer = fixture((phase, moved) => postMessage({ lab: phase, moved }));
self.WebSocket = peer.Socket;
self.addEventListener('message', (e) => {
  if (e.data?.lab === 'arm') {
    e.stopImmediatePropagation();
    peer.hold(1200);
    postMessage({ lab: 'armed' });
  }
});
postMessage({ lab: 'invite', value: peer.invite });
