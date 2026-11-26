# Cross-build image for the Windows receiver (x86_64-pc-windows-gnu).
# Built and used by packaging/windows/build.sh.
FROM rust:1.99-bookworm
RUN apt-get update \
 && apt-get install -y --no-install-recommends \
      gcc-mingw-w64-x86-64 g++-mingw-w64-x86-64 nasm nsis imagemagick \
 && rm -rf /var/lib/apt/lists/* \
 && update-alternatives --set x86_64-w64-mingw32-gcc /usr/bin/x86_64-w64-mingw32-gcc-posix \
 && update-alternatives --set x86_64-w64-mingw32-g++ /usr/bin/x86_64-w64-mingw32-g++-posix \
 && ln -s "$(ls -d /usr/lib/gcc/x86_64-w64-mingw32/*-posix)" /opt/mingw-gcc \
 && rustup target add x86_64-pc-windows-gnu
