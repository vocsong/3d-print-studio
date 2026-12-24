# A first look at a real P2S

Studio can watch a Bambu Lab P2S in your network. It has no code that could send it a file or an order. **Nobody has tried this with a real printer yet**, so this is how to find out whether it works.

## Before

1. On the printer's screen, turn on LAN Only and Developer Mode, as Bambu Lab's manual for the P2S says.
2. Write down its address in your network and its access code. Don't put the code into a message, a file or a ticket.

## Look

1. In Studio, choose **Printers > Add a printer**, and fill in the address and the code.
2. Studio shows the certificate that the printer has, with a serial number in it. Compare that number with the one on the printer's screen. Only go on if they're the same: the code is sent to that certificate and nothing else.
3. Compare what Studio shows with the printer: what it's doing, temperatures, firmware, and each spool in the AMS.
4. Change a spool, turn the printer off and on, and start a print at the printer. Studio should notice each of these within seconds.

Tell what was different, together with the report from **Settings > If something is wrong**. It has no address, serial number or code in it.

## Rules for later

Studio may only send something to a real printer once each of these was tried with somebody next to it, and the owner agreed to it: sending a file, starting, pausing, going on, and stopping. A simulated printer never counts as proof for a real one. Never update the firmware just to try something.
