const { app, BrowserWindow } = require("electron");
let win;
app.whenReady().then(() => {
  win = new BrowserWindow({ webPreferences: { sandbox: true } });
  win.loadURL(process.argv.at(-1));
});
