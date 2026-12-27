Teal without a window, for servers

You control it in a browser. It looks the same as Teal on a PC.

Linux (64-bit Intel or AMD, with systemd)
  tar -xzf Teal-Server-*-linux-x86_64.tar.gz
  cd Teal-Server-*
  sudo sh install.sh

Windows Server, also without a desktop
  Unpack the zip file. In PowerShell as an administrator, in that folder:
  powershell -ExecutionPolicy Bypass -File install.ps1

Both ask for a name, a password and a port, and then show the address to open. Your browser
warns once, because Teal made its certificate itself. Compare the fingerprint with the one
that the setup shows, then continue. Teal shows it again with: teal-server fingerprint
(with the same --data as below).

To update, unpack the new version and run the same command again.

Good to know
* An admin of the web panel can save files in every folder that Teal may write to.
* Don't open the port to the whole internet. For access from outside, a VPN to your own
  network is safer.
* Everyone you share a torrent with can see your IP address.
* A new password for somebody, while Teal is stopped:
  Linux    sudo systemctl stop teal
           sudo -u teal teal-server --data /var/lib/teal/data user NAME
           sudo systemctl start teal
  Windows  & "$env:ProgramFiles\Teal Server\teal-server.exe" --data "$env:ProgramData\Teal Server\data" stop
           (the same with: user NAME), then: Start-ScheduledTask 'Teal Server'

Remove it
  Linux    sudo systemctl disable --now teal
           sudo rm /usr/local/bin/teal-server /etc/systemd/system/teal.service
           Your downloads and settings stay in /var/lib/teal.
  Windows  Stop Teal as above, then: Unregister-ScheduledTask 'Teal Server'
           Delete "Teal Server" in Program Files. Downloads and settings stay in ProgramData.
