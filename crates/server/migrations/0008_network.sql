-- Where a machine's sandboxes may connect. Never the host or private networks.
ALTER TABLE machines
    -- Anywhere on the internet, instead of only to the destinations.
    ADD COLUMN public_internet boolean NOT NULL DEFAULT false,
    -- Common Git hosts and package registries.
    ADD COLUMN destinations text[] NOT NULL DEFAULT ARRAY[
        'github.com', 'codeload.github.com', '*.githubusercontent.com',
        'gitlab.com', 'bitbucket.org', 'codeberg.org',
        'registry.npmjs.org', 'registry.yarnpkg.com',
        'pypi.org', 'files.pythonhosted.org',
        'crates.io', 'index.crates.io', 'static.crates.io',
        'proxy.golang.org', 'sum.golang.org',
        'rubygems.org', 'index.rubygems.org',
        'repo.maven.apache.org', 'repo1.maven.org',
        'deb.debian.org', 'security.debian.org',
        'archive.ubuntu.com', 'security.ubuntu.com', 'ports.ubuntu.com',
        'dl-cdn.alpinelinux.org'
    ];
