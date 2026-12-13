const bridge = {
  local: true,
  send(input) {
    return new Promise(resolve => {
      const id = ++this.sequence;
      this.pending.set(id, resolve);
      window.ipc.postMessage(JSON.stringify({ id, input }));
    });
  },
  sequence: 0,
  pending: new Map(),
  receive(id, result) {
    this.pending.get(id)?.(result);
    this.pending.delete(id);
  }
};
