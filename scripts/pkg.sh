#!/bin/sh
S=/tmp/claude-1000/s/638389799137/scratchpad; cd ~/Projects/TrellisDesktop-pkgbuilds/trellis-desktop-local && makepkg -f --noconfirm > $S/makepkg-trial.log 2>&1; echo "exit=$?"
P=$(ls -t *.pkg.tar.zst | head -1); ls -lh "$P"; bsdtar -tf "$P" | grep -E "usr/bin/|onnx|\.so" ; tail -3 $S/makepkg-trial.log
