import json
import struct

import numpy as np
import pytest
from ase import Atoms
from ase.calculators.vasp import VaspChargeDensity
from ase.units import Bohr
from fastapi.testclient import TestClient

from backend.app.core.config import Settings, WorkspaceConfig
from backend.app.main import create_app


VASP = """difference
2
1 0 0
0.5 1 0
0 0 1
H
1
Selective dynamics
Direct
0.25 0.5 0 T T T

2 3 2
-8 0 8 16 24 32
40 48 56 64 72 80
"""

CUBE = """orbital
OUTER LOOP: X, MIDDLE LOOP: Y, INNER LOOP: Z
1 -1 0 1
2 1 0 0
3 0 1 0
2 0 0 1
8 0 0 0 1
0 1 2 3 4 5
6 7 8 9 10 11
"""


@pytest.fixture
def client(tmp_path):
    return TestClient(create_app(Settings(workspace=WorkspaceConfig(root=tmp_path))))


def unpack(response):
    assert response.status_code == 200, response.content[:150]
    length, = struct.unpack_from('<I', response.content)
    metadata = json.loads(response.content[4:4 + length])
    return metadata, np.frombuffer(response.content, dtype='<f4', offset=4 + length).reshape(metadata['shape'])


def test_frequency_modes(client, tmp_path):
    (tmp_path / 'OUTCAR').write_text(''' VRHFIN =H: s1
 ions per type = 2
 direct lattice vectors reciprocal lattice vectors
 1 0 0 1 0 0
 0 2 0 0 1 0
 0 0 3 0 0 1
 1 f = 12.000 THz 75.4 2PiTHz 400.0 cm-1 49.6 meV
 X Y Z dx dy dz
 0 0 0 1 0 0
 1 0 0 -1 0 0
 2 f/i= 1.23 THz 7.7 2PiTHz 41.0 cm-1 5.08 meV
 X Y Z dx dy dz
 0 0 0 1 0 0
''', encoding='utf-8')
    data = client.get('/api/structures/frequencies?path=OUTCAR').json()
    assert data['symbols'] == ['H', 'H'] and data['cell'][2][2] == 3
    real, imaginary = data['modes']
    assert not real['imaginary'] and real['vectors'][1] == [-1, 0, 0]
    assert imaginary == dict(index=2, imaginary=True, thz=1.23, cm=41, mev=5.08)


def test_latest_frequency_block_and_potcar_symbols(client, tmp_path):
    path = tmp_path / 'OUTCAR'
    path.write_text(''' POTCAR: PAW_PBE Fe_pv 06Sep2000
 POTCAR: PAW_PBE O 08Apr2002
 ions per type = 1 1
 1 f = 14 THz 87 2PiTHz 466 cm-1 58 meV
 2 f = 12 THz 75 2PiTHz 400 cm-1 49 meV
 1 f/i=  1.23 THz   7.7 2PiTHz  41.0 cm-1  5.08 meV
 X Y Z dx dy dz
 0 0 0 1D-1 0 0
 1 0 0 -1D-1 0 0
''', encoding='utf-8')
    data = client.get('/api/structures/frequencies?path=OUTCAR').json()
    assert data['symbols'] == ['Fe', 'O']
    mode, = data['modes']
    assert mode['imaginary'] and mode['vectors'][0][0] == 0.1
    path.write_text(' NIONS = 2\n', encoding='utf-8')
    assert client.get('/api/structures/frequencies?path=OUTCAR').json()['modes'] == []


def test_ase_signed_density_sampling(client, tmp_path):
    field = VaspChargeDensity(None)
    field.atoms = [Atoms('OH', positions=[[0, 0, 0], [0, 0, 1]], cell=[4, 5, 6], pbc=True)]
    density = np.linspace(-1, 1, 120 * 3 * 4).reshape(120, 3, 4)
    field.chg = [density]
    field.write(str(tmp_path / 'CHGCAR_diff'), format='chgcar')
    metadata, values = unpack(client.get('/api/structures/volume?path=CHGCAR_diff'))
    assert metadata['shape'] == [113, 4, 5] and metadata['symbols'] == ['O', 'H']
    listing = client.get('/api/files/list', params={'path': '.'}).json()
    item = next(item for item in listing['items'] if item['name'] == 'CHGCAR_diff')
    assert item['preview_type'] == 'file' and item['format'] == 'vasp-density'
    indices = np.rint(np.array(metadata['axes'][0][:-1]) * 120).astype(int)
    np.testing.assert_allclose(values[:-1, :-1, :-1], density[indices], atol=1e-6)


@pytest.mark.parametrize('name, divisor', [('CHGDIFF', 8), ('CHGCAR_diff', 8), ('ELFCAR', 1), ('LOCPOT', 1)])
def test_vasp_field(client, tmp_path, name, divisor):
    (tmp_path / name).write_text(VASP + 'augmentation occupancies\n', encoding='utf-8')
    metadata, values = unpack(client.get('/api/structures/volume', params={'path': name}))
    assert metadata['format'] == client.get('/api/files/list').json()['items'][0]['format']
    assert metadata['positions'] == [[1, 1, 0]] and metadata['source_shape'] == [2, 3, 2]
    expected = np.arange(-8, 88, 8).reshape((2, 3, 2), order='F') / divisor
    np.testing.assert_allclose(values, np.pad(expected, ((0, 1),) * 3, mode='wrap'))


def test_cube_grid(client, tmp_path):
    path = tmp_path / 'orbital.cube'
    path.write_text(CUBE, encoding='utf-8')
    metadata, values = unpack(client.get('/api/structures/volume?path=orbital.cube'))
    assert metadata['origin'] == pytest.approx([-Bohr, 0, Bohr])
    assert metadata['cell'][1][1] == pytest.approx(2 * Bohr)
    np.testing.assert_array_equal(values, np.arange(12).reshape(2, 3, 2))
    path.write_text(CUBE.replace('1 -1 0 1', '1 -1 0 1 2'), encoding='utf-8')
    assert client.get('/api/structures/volume?path=orbital.cube').status_code == 422


def test_bounded_preview(tmp_path):
    settings = Settings(workspace=WorkspaceConfig(root=tmp_path))
    settings.viewer.max_file_size_mb = 0
    client = TestClient(create_app(settings))
    (tmp_path / 'CHGCAR').write_text(VASP.rsplit('80', 1)[0], encoding='utf-8')
    for endpoint in ('volume', 'frequencies'):
        url = f'/api/structures/{endpoint}'
        assert client.get(url + '?path=../outside&force=true').status_code == 403
        assert client.get(url + '?path=CHGCAR').status_code == 413
    assert client.get('/api/structures/volume?path=CHGCAR&force=true').status_code == 422
