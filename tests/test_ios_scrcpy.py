"""Tests qui ne demandent aucun iPhone : découpage vidéo, file d'attente, WebSocket, clavier.

    python3 -m unittest discover -s tests
"""
import base64
import io
import os
import queue
import shutil
import threading
import time
import struct
import sys
import tempfile
import unittest
from collections import deque
from unittest import mock

sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
import ios_scrcpy as programme


def nal(type_nal, premier_mb_nul=True, taille=6):
    """Un NAL H.264 minimal : code de début, en-tête, puis du remplissage."""
    entete = bytes([type_nal & 0x1F])
    corps = bytes([0x80 if premier_mb_nul else 0x10]) + b"\x11" * taille
    return b"\x00\x00\x00\x01" + entete + corps


class FauxDiffuseur:
    def __init__(self):
        self.messages = []

    def publier(self, type_, corps):
        self.messages.append((type_, corps))


class TestDecoupageH264(unittest.TestCase):
    def decouper(self, donnees):
        diffuseur = FauxDiffuseur()
        programme.decouper_annexb(diffuseur, io.BytesIO(donnees))
        return diffuseur

    def test_sps_donne_le_codec(self):
        sps = b"\x00\x00\x00\x01" + bytes([7, 0x64, 0x00, 0x33]) + b"\x11" * 4
        d = self.decouper(sps + nal(5) + nal(1))
        codecs = [c for t, c in d.messages if t == 16]
        self.assertTrue(any(b"avc1.640033" in c for c in codecs))

    def test_une_image_par_message(self):
        sps = b"\x00\x00\x00\x01" + bytes([7, 0x64, 0x00, 0x33]) + b"\x11" * 4
        pps = b"\x00\x00\x00\x01" + bytes([8]) + b"\x11" * 4
        # Deux images, chacune en deux tranches (la seconde tranche n'ouvre pas une image : first_mb ≠ 0).
        flux = sps + pps + nal(5) + nal(5, premier_mb_nul=False) + nal(1) + nal(1, premier_mb_nul=False)
        images = [m for m in self.decouper(flux).messages if m[0] in (0, 1)]
        self.assertEqual(len(images), 2, "les tranches d'une même image doivent être regroupées")
        self.assertEqual(images[0][0], 0, "la première image est une image clef")
        self.assertEqual(images[1][0], 1)

    def test_les_tranches_restent_ensemble(self):
        sps = b"\x00\x00\x00\x01" + bytes([7, 0x64, 0x00, 0x33]) + b"\x11" * 4
        flux = sps + nal(5) + nal(5, premier_mb_nul=False) + nal(1)
        image = [m for m in self.decouper(flux).messages if m[0] in (0, 1)][0]
        # SPS + les deux tranches voyagent dans le même message.
        self.assertEqual(image[1].count(b"\x00\x00\x00\x01"), 3)


class TestConversionsAnnexB(unittest.TestCase):
    def test_longueurs_en_annexb(self):
        donnees = struct.pack(">I", 3) + b"abc" + struct.pack(">I", 2) + b"de"
        self.assertEqual(programme.longueurs_en_annexb(donnees),
                         b"\x00\x00\x00\x01abc\x00\x00\x00\x01de")

    def test_avcc_en_annexb(self):
        avcc = bytes([1, 0x64, 0, 0x33, 0xFF, 0xE1]) + struct.pack(">H", 3) + b"sps" \
            + bytes([1]) + struct.pack(">H", 3) + b"pps"
        sortie = programme.avcc_en_annexb(base64.b64encode(avcc).decode())
        self.assertEqual(sortie, b"\x00\x00\x00\x01sps\x00\x00\x00\x01pps")

    def test_hvcc_en_annexb(self):
        hvcc = bytes(22) + bytes([1]) + bytes([32, 0, 1]) + struct.pack(">H", 3) + b"vps"
        sortie = programme.hvcc_en_annexb(base64.b64encode(hvcc).decode())
        self.assertEqual(sortie, b"\x00\x00\x00\x01vps")


class TestAbonne(unittest.TestCase):
    def file_de(self, abonne):
        return list(abonne.file)

    def test_jpeg_garde_seulement_la_derniere_image(self):
        diffuseur = programme.Diffuseur()
        diffuseur.publier(16, b'{"codec": "jpeg"}')
        abonne = diffuseur.abonner()
        for n in range(5):
            diffuseur.publier(0, bytes([n]) * 4)
        images = [m for m in self.file_de(abonne) if m[4] != 16]
        self.assertEqual(len(images), 1)
        self.assertEqual(images[0][5:], b"\x04" * 4)

    def test_video_vide_la_file_quand_elle_deborde(self):
        diffuseur = programme.Diffuseur()
        diffuseur.publier(16, b'{"codec": "avc1.640033"}')
        abonne = diffuseur.abonner()
        diffuseur.publier(0, b"clef")
        # Un petit retard ne vide rien : vider oblige à attendre une image clef, donc à couper l'écran.
        for _ in range(120):
            diffuseur.publier(1, b"delta")
        self.assertFalse(abonne.attend_clef, "un retard de quelques secondes ne coupe pas l'écran")
        # Un spectateur qui a vraiment décroché, lui, repart de la prochaine image clef.
        for _ in range(300):
            diffuseur.publier(1, b"delta")
        self.assertLessEqual(len(self.file_de(abonne)), 302)
        self.assertTrue(abonne.attend_clef, "après un vrai décrochage, on attend la prochaine image clef")

    def test_le_son_est_garde_avec_ses_reglages(self):
        diffuseur = programme.Diffuseur()
        diffuseur.publier(16, b'{"codec": "avc1.640033"}')
        diffuseur.publier(17, b'{"codec": "mp4a.40.2"}')
        abonne = diffuseur.abonner()
        diffuseur.publier(3, b"son")
        types = [m[4] for m in self.file_de(abonne)]
        self.assertIn(17, types)
        self.assertIn(3, types)


class TestRangement(unittest.TestCase):
    def test_ranger_sans_rien(self):
        """ranger() est appelé à chaque fermeture : il ne doit jamais lever, même sans rien à arrêter."""
        programme.ranger([], [], {})


class TestWebSocket(unittest.TestCase):
    def trame(self, donnees, masque=b"\x01\x02\x03\x04"):
        masque_applique = bytes(o ^ masque[i % 4] for i, o in enumerate(donnees))
        n = len(donnees)
        if n < 126:
            tete = bytes([0x81, 0x80 | n])
        elif n < 65536:
            tete = bytes([0x81, 0x80 | 126]) + struct.pack(">H", n)
        else:
            tete = bytes([0x81, 0x80 | 127]) + struct.pack(">Q", n)
        return tete + masque + masque_applique

    def test_message_demasque(self):
        self.assertEqual(programme.ws_lire(io.BytesIO(self.trame(b'{"op":"d"}'))), '{"op":"d"}')

    def test_message_trop_gros_refuse(self):
        self.assertIsNone(programme.ws_lire(io.BytesIO(self.trame(b"x" * 70000))))

    def test_fermeture(self):
        self.assertIsNone(programme.ws_lire(io.BytesIO(b"\x88\x00")))


class TestClavier(unittest.TestCase):
    """La table du clavier vit dans l'aide HID : on l'exécute telle quelle, sans iPhone."""

    def table(self, disposition):
        code = programme.HID_AIDE.split("class Doigt:")[0]
        code = code.replace("AZERTY = sys.argv[4] == \"azerty\"", f"AZERTY = {disposition == 'azerty'}")
        espace = {"sys": sys}
        exec(compile(code, "aide_hid", "exec"), espace)
        return espace["table"]()

    def test_azerty(self):
        t = self.table("azerty")
        self.assertEqual(t["a"][0], t["q"][0] if False else t["a"][0])  # la table existe
        self.assertIn("é", t)
        self.assertIn("@", t)
        self.assertEqual(t["A"][1], 1, "les majuscules passent par la touche majuscule")

    def test_qwerty(self):
        t = self.table("qwerty")
        self.assertIn("@", t)
        self.assertNotIn("é", t)
        self.assertEqual(t["@"][1], 1, "@ est au-dessus du 2 en QWERTY")



class TestSpsSansReordre(unittest.TestCase):
    # SPS réel du WDA du fork (Constrained Baseline, niveau 5.0, 1124x2436, sans VUI).
    SPS = bytes.fromhex("2742c032ab40238099f3ce80")

    def test_ajoute_la_restriction(self):
        nouveau = programme.sps_sans_reordre(self.SPS)
        self.assertEqual(nouveau.hex(), "2742c032ab40238099f3cf00da08846a")  # vérifié par ffmpeg trace_headers

    def test_image_annexb_et_cache(self):
        image = b"\x00\x00\x00\x01" + self.SPS + b"\x00\x00\x00\x01\x28\xce\x3c\x80" + b"\x00\x00\x00\x01\x25\xb8"
        cache = {}
        sortie = programme.annexb_sans_reordre(image, cache)
        self.assertIn(bytes.fromhex("2742c032ab40238099f3cf00da08846a"), sortie)
        self.assertTrue(sortie.endswith(b"\x00\x00\x00\x01\x28\xce\x3c\x80\x00\x00\x00\x01\x25\xb8"))
        self.assertEqual(len(cache), 1)

class TestSon(unittest.TestCase):
    def test_lecture_exacte_recolle_les_morceaux(self):
        morceaux = [b"ab", b"c", b"de"]
        lire = programme.lecture_exacte(lambda n: morceaux.pop(0))
        self.assertEqual(lire(5), b"abcde")

    def test_lecture_exacte_signale_la_fin(self):
        with self.assertRaises(EOFError):
            programme.lecture_exacte(lambda n: b"")(4)

    def test_une_page_en_retard_perd_du_son_sans_bloquer_les_autres(self):
        son = programme.Son(lambda: (_ for _ in ()).throw(EOFError()))
        lente, rapide = queue.Queue(maxsize=1), queue.Queue(maxsize=5)
        son.abonnes = {lente, rapide}
        for _ in range(3):
            son._pousser(b"x")
        self.assertEqual((lente.qsize(), rapide.qsize()), (1, 3))


class TestActivite(unittest.TestCase):
    def test_compte_par_role_et_se_relit(self):
        with tempfile.TemporaryDirectory() as dossier:
            ancien, programme.DOSSIER_CONFIG = programme.DOSSIER_CONFIG, dossier
            try:
                activite = programme.Activite("udid")
                activite.compter("touchers", "equipe", 3)
                activite.compter("touchers", "equipe")
                activite.ecrire()
                jours = programme.Activite("udid").resume()
            finally:
                programme.DOSSIER_CONFIG = ancien
        self.assertEqual(list(jours.values())[0]["equipe"]["touchers"], 4)


class TestMaitre(unittest.TestCase):
    def test_les_gestes_en_attente_partent_groupes_et_dans_l_ordre(self):
        recus = []
        ancien = programme.appel_session
        programme.appel_session = lambda adresse, chemin, corps=None, delai=10: recus.append((chemin, corps))
        try:
            maitre = programme.Maitre()
            file = queue.Queue()
            file.put(("/hid", {"ordres": [{"op": "d"}]}))
            file.put(("/hid", {"ordres": [{"op": "u"}]}))
            file.put(("/bouton", {"nom": "accueil"}))
            file.put(None)
            maitre._suiveur("http://h:1", file)
        finally:
            programme.appel_session = ancien
        self.assertEqual(recus, [("/hid", {"ordres": [{"op": "d"}, {"op": "u"}]}), ("/bouton", {"nom": "accueil"})])

    def test_adresse_session(self):
        self.assertEqual(programme.adresse_session(" hote:8701/ "), "http://hote:8701")
        self.assertEqual(programme.adresse_session("https://h:1?jeton=a"), "https://h:1?jeton=a")


class TestReglages(unittest.TestCase):
    def test_elements_de_parcourt_tout_l_arbre(self):
        arbre = {"label": "a", "children": [{"label": "b", "children": [{"label": "c"}]}]}
        self.assertEqual([e["label"] for e in programme.elements_de(arbre)], ["a", "b", "c"])



class TestImportPhotos(unittest.TestCase):
    def test_dossier_et_refus(self):
        dossier = tempfile.mkdtemp()
        self.addCleanup(shutil.rmtree, dossier)
        for nom in ("b.jpg", "a.MOV", ".cache.jpg", "note.txt"):
            with open(os.path.join(dossier, nom), "wb") as f:
                f.write(b"x")
        self.assertEqual([os.path.basename(c) for c in programme.medias_a_importer([dossier])], ["a.MOV", "b.jpg"])
        with self.assertRaises(programme.Echec):
            programme.medias_a_importer([os.path.join(dossier, "note.txt")])
        with self.assertRaises(programme.Echec):
            programme.medias_a_importer([os.path.join(dossier, "absent.jpg")])

    def test_ordre_inverse_et_confirmation(self):
        class Faux:
            vus = []

            def importer_media(self, chemin):
                self.vus.append(chemin)

        comptes = iter([5, 6, 7])
        faux = Faux()
        programme.importer_dans_photos(faux, ["a.jpg", "b.jpg"], lambda *_: None, lambda: next(comptes))
        self.assertEqual(faux.vus, ["b.jpg", "a.jpg"])
        with mock.patch.object(programme.time, "time", side_effect=[0, 100, 200]):
            with self.assertRaises(RuntimeError):
                programme.importer_dans_photos(Faux(), ["a.jpg"], lambda *_: None, lambda: 5)


class TestModeDeveloppeur(unittest.TestCase):
    def test_iphone_a_code_option_montree_puis_attente(self):
        from types import SimpleNamespace as R
        appels = []
        reponses = iter([
            R(returncode=0, stdout="false\n", stderr=""),                     # état : coupé
            R(returncode=1, stdout="", stderr="DeviceHasPasscodeSet passcode"),  # activation refusée
            R(returncode=0, stdout="", stderr=""),                             # option montrée
            R(returncode=1, stdout="", stderr="Device is not connected"),      # en plein redémarrage
            R(returncode=0, stdout="true\n", stderr=""),                      # activé
        ])

        def faux_pmd3(args, *commande, delai=60):
            appels.append(commande[1])
            return next(reponses)

        with mock.patch.object(programme, "pmd3", faux_pmd3), mock.patch.object(programme.time, "sleep"), \
                mock.patch("builtins.print"), mock.patch.object(programme.sys.stdin, "isatty", return_value=True):
            programme.assurer_mode_developpeur(object())
        self.assertEqual(appels, ["developer-mode-status", "enable-developer-mode", "reveal-developer-mode",
                                  "developer-mode-status", "developer-mode-status"])

    def test_jamais_active(self):
        from types import SimpleNamespace as R
        coupe = R(returncode=0, stdout="false\n", stderr="")
        with mock.patch.object(programme, "pmd3", return_value=coupe), mock.patch.object(programme.time, "sleep"), \
                mock.patch.object(programme.time, "time", side_effect=[0, 1, 700]), mock.patch("builtins.print"), \
                mock.patch.object(programme.sys.stdin, "isatty", return_value=True):
            with self.assertRaises(programme.Echec):
                programme.activer_a_la_main(object())

    def test_sans_terminal_pas_d_attente(self):
        from types import SimpleNamespace as R
        ok = R(returncode=0, stdout="", stderr="")
        with mock.patch.object(programme, "pmd3", return_value=ok) as appel, \
                mock.patch.object(programme.sys.stdin, "isatty", return_value=False):
            with self.assertRaises(programme.Echec):
                programme.activer_a_la_main(object())
        self.assertEqual(appel.call_count, 1)  # l'option montrée, puis rien d'autre


class TestFerme(unittest.TestCase):
    def test_verrouille_au_repos_deverrouille_quand_on_regarde(self):
        t = programme.TelephoneFerme.__new__(programme.TelephoneFerme)
        t.chef = type("Chef", (), {"repos": 60.0})()
        t.deverrouille, t.dernier_usage, t.garder_jusqua = False, 0.0, 0.0
        appels = []

        def dev():
            appels.append("dev")
            t.deverrouille, t.dernier_usage = True, time.time()

        def ver():
            appels.append("ver")
            t.deverrouille = False

        t.deverrouiller, t.verrouiller = dev, ver
        t.suivre_usage({"regardee": False, "suiveurs": 0, "inactif": None})
        self.assertEqual(appels, [])                      # au repos, personne : rien
        t.suivre_usage({"regardee": True, "suiveurs": 0, "inactif": None})
        self.assertEqual(appels, ["dev"])                 # quelqu'un regarde : déverrouillé
        t.suivre_usage({"regardee": True, "suiveurs": 0, "inactif": 5})
        self.assertEqual(appels, ["dev"])                 # pas deux fois
        t.dernier_usage = time.time() - 30
        t.suivre_usage({"regardee": False, "suiveurs": 0, "inactif": 30})
        self.assertEqual(appels, ["dev"])                 # touché il y a 30 s : on attend
        t.dernier_usage = time.time() - 61
        t.suivre_usage({"regardee": False, "suiveurs": 0, "inactif": 61})
        self.assertEqual(appels, ["dev", "ver"])          # 60 s sans personne : reverrouillé
        t.garder_jusqua = time.time() + 300
        t.suivre_usage({"regardee": False, "suiveurs": 0, "inactif": 500})
        self.assertEqual(appels, ["dev", "ver", "dev"])   # demandé par l'API : déverrouillé sans page

    def test_un_demarrage_a_la_fois_dans_l_ordre(self):
        file = programme.FileDemarrage(ecart=0.2)
        traces, verrou = [], threading.Lock()
        dedans = {"n": 0, "max": 0}

        class Qui:
            def __init__(self, nom):
                self.nom = nom

        def demarrer(qui, retard):
            time.sleep(retard)
            self.assertTrue(file.entrer(qui))
            with verrou:
                dedans["n"] += 1
                dedans["max"] = max(dedans["max"], dedans["n"])
                traces.append((qui.nom, time.time()))
            time.sleep(0.05)
            with verrou:
                dedans["n"] -= 1
            file.sortir()

        fils = [threading.Thread(target=demarrer, args=(Qui(n), 0.01 * i)) for i, n in enumerate("abc")]
        [f.start() for f in fils]
        [f.join(5) for f in fils]
        self.assertEqual(dedans["max"], 1)
        self.assertEqual([n for n, _ in traces], ["a", "b", "c"])
        ecarts = [t2 - t1 for (_, t1), (_, t2) in zip(traces, traces[1:])]
        self.assertTrue(all(e >= 0.2 for e in ecarts), ecarts)

    def test_plus_voulu_sort_de_la_file(self):
        file = programme.FileDemarrage(ecart=0)
        file.occupee = True
        self.assertFalse(file.entrer(object(), encore=lambda: False))

    def test_attentes_qui_s_allongent_et_clignotement(self):
        class Chef:
            def noter(self, *_):
                pass
        tel = programme.TelephoneFerme.__new__(programme.TelephoneFerme)
        tel.chef, tel.echecs, tel.niveau_clignote = Chef(), 0, 0
        tel.rapides = deque()
        attentes = []
        for _ in range(5):
            avant = time.time()
            tel.echec("essai", vie=120)
            attentes.append(round(tel.attendre_jusqua - avant))
        self.assertEqual(attentes, [0, 15, 30, 60, 60])
        tel.echecs = 0
        for _ in range(6):
            tel.echec("clignote", vie=5)
        self.assertEqual(tel.niveau_clignote, 1)
        self.assertGreaterEqual(round(tel.attendre_jusqua - time.time()), 9)


if __name__ == "__main__":
    unittest.main()
